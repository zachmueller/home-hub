-- Lets the router read the one-minute rollup, for its `db_rows_per_day` health
-- metric: sum(count) over the last 24 hours. It still can't read the raw
-- readings.
--
-- A view runs with its owner's rights, so this needs no grant on the tables
-- underneath.

GRANT SELECT ON readings_1m TO router;
