-- The series lookup table, the two value hypertables, and the two operational
-- tables. Follows the store note's schema: "Schema: one narrow hypertable" and
-- "Operational tables".

-- One row per (device_id, sensor_id) pair. The hypertables store only the
-- integer series_id.
CREATE TABLE series (
    series_id     INTEGER GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    device_id     TEXT        NOT NULL,
    sensor_id     TEXT        NOT NULL,
    kind          TEXT        NOT NULL DEFAULT 'numeric'
                              CHECK (kind IN ('numeric', 'text')),
    unit          TEXT,
    device_class  TEXT,
    description   TEXT,
    value_labels  JSONB,      -- enum codes, e.g. {"0": "standby", "1": "running"}
    source        TEXT        NOT NULL DEFAULT 'live',  -- 'live' or 'legacy'
    first_seen    TIMESTAMPTZ NOT NULL DEFAULT now(),
    UNIQUE (device_id, sensor_id)
);

-- Every numeric reading, including booleans (0/1) and enum codes.
CREATE TABLE sensor_readings (
    time       TIMESTAMPTZ      NOT NULL,
    series_id  INTEGER          NOT NULL REFERENCES series,
    value      DOUBLE PRECISION NOT NULL
);

SELECT create_hypertable('sensor_readings', by_range('time', INTERVAL '1 day'));

-- Blocks duplicates from MQTT redelivery and replays.
CREATE UNIQUE INDEX sensor_readings_series_id_time_idx
    ON sensor_readings (series_id, time DESC);

-- Convenience view for people and Grafana.
CREATE VIEW readings AS
SELECT r.time, s.device_id, s.sensor_id, r.value
FROM sensor_readings r JOIN series s USING (series_id);

-- Values that really are text (firmware versions, error messages). Sparse, so
-- the chunks are long.
CREATE TABLE sensor_text (
    time       TIMESTAMPTZ NOT NULL,
    series_id  INTEGER     NOT NULL REFERENCES series,  -- series.kind = 'text'
    value      TEXT        NOT NULL
);

SELECT create_hypertable('sensor_text', by_range('time', INTERVAL '30 days'));

CREATE UNIQUE INDEX sensor_text_series_id_time_idx
    ON sensor_text (series_id, time DESC);

-- Every command the router forwards, rejects or observes. Kept forever.
CREATE TABLE commands (
    time       TIMESTAMPTZ NOT NULL,
    device_id  TEXT        NOT NULL,
    topic      TEXT        NOT NULL,
    payload    TEXT        NOT NULL,
    class      TEXT        NOT NULL CHECK (class IN ('guarded', 'direct')),
    outcome    TEXT        NOT NULL CHECK (outcome IN ('forwarded', 'rejected', 'observed')),
    reason     TEXT        -- why it was rejected
);

SELECT create_hypertable('commands', by_range('time', INTERVAL '90 days'));

CREATE INDEX commands_device_id_time_idx ON commands (device_id, time DESC);

-- The dead-letter table for messages the router can't ingest.
CREATE TABLE rejected_messages (
    time       TIMESTAMPTZ NOT NULL,   -- when the router received it
    device_id  TEXT,                   -- from the topic; NULL if the topic couldn't be parsed
    topic      TEXT        NOT NULL,
    reason     TEXT        NOT NULL,   -- e.g. 'malformed', 'unknown_version', 'kind_mismatch'
    detail     TEXT,
    payload    BYTEA       NOT NULL    -- raw bytes, which may not be valid UTF-8
);

SELECT create_hypertable('rejected_messages', by_range('time', INTERVAL '1 day'));
