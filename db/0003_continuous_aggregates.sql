-- One-minute and one-hour rollups, to speed up queries over long time ranges.
-- They don't replace the raw data. Follows the store note's "Retention and
-- continuous aggregates" section.
--
-- They store sum and count, not avg: an average of averages is wrong when
-- buckets hold different numbers of samples. Compute sum / count when
-- querying.
--
-- WITH NO DATA lets these run inside the migration's transaction. The tables
-- are empty at this point, and the refresh policies below fill the views from
-- then on.

CREATE MATERIALIZED VIEW readings_1m
WITH (timescaledb.continuous, timescaledb.materialized_only = false) AS
SELECT time_bucket('1 minute', time) AS bucket,
       series_id,
       sum(value)   AS sum,
       count(*)     AS count,
       min(value)   AS min,
       max(value)   AS max
FROM sensor_readings
GROUP BY bucket, series_id
WITH NO DATA;

-- Built from readings_1m, so its refresh never scans raw data.
CREATE MATERIALIZED VIEW readings_1h
WITH (timescaledb.continuous, timescaledb.materialized_only = false) AS
SELECT time_bucket('1 hour', bucket) AS bucket,
       series_id,
       sum(sum)     AS sum,
       sum(count)   AS count,
       min(min)     AS min,
       max(max)     AS max
FROM readings_1m
GROUP BY 1, series_id
WITH NO DATA;

-- end_offset skips the bucket that's still filling. start_offset is how far
-- back each refresh looks for late data.
SELECT add_continuous_aggregate_policy('readings_1m',
    start_offset      => INTERVAL '3 days',
    end_offset        => INTERVAL '1 minute',
    schedule_interval => INTERVAL '5 minutes');

SELECT add_continuous_aggregate_policy('readings_1h',
    start_offset      => INTERVAL '7 days',
    end_offset        => INTERVAL '1 hour',
    schedule_interval => INTERVAL '30 minutes');
