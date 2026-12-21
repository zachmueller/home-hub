-- Compression for the one-minute rollup.
--
-- Measured in WP6 (docs/sizing.md): uncompressed, readings_1m is about 9.8MB
-- a day for the inverter alone, more than the compressed raw readings it
-- summarises. Segmented by series, like the raw table, it compresses about
-- 23 to 1.
--
-- Chunks are compressed once they're more than 7 days old, well clear of the
-- refresh policy's 3-day window. readings_1m's chunks are 10 days long, so the
-- newest two or three stay uncompressed. The history import refreshes old days
-- into compressed chunks, which was checked in dev (decision 48).
--
-- readings_1h is small (about 20MB for the whole old archive), so it stays
-- uncompressed.

ALTER MATERIALIZED VIEW readings_1m SET (
    timescaledb.compress = true,
    timescaledb.compress_segmentby = 'series_id',
    timescaledb.compress_orderby   = 'bucket DESC'
);

SELECT add_compression_policy('readings_1m', compress_after => INTERVAL '7 days');
