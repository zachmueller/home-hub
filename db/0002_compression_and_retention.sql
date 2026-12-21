-- Compression for the readings, and retention for the dead-letter table.
-- Follows the store note's "Compression" and "Operational tables" sections.
--
-- Raw readings are kept forever: there is deliberately no retention policy on
-- sensor_readings, sensor_text or commands.

ALTER TABLE sensor_readings SET (
    timescaledb.compress,
    timescaledb.compress_segmentby = 'series_id',
    timescaledb.compress_orderby   = 'time DESC'
);

-- Chunks line up with UTC midnight, so the newest one to two days stay
-- uncompressed.
SELECT add_compression_policy('sensor_readings', INTERVAL '1 day');

SELECT add_retention_policy('rejected_messages', INTERVAL '30 days');
