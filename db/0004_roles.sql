-- The two roles from the store note's "Access" table.
--
-- No passwords here. The roles are created without one, so they can't log in
-- until the migrate tool sets a password from the environment.

-- Roles belong to the whole cluster, not this database, so they may already
-- exist (for example after the database was dropped and recreated).
DO $$
BEGIN
    IF NOT EXISTS (SELECT FROM pg_roles WHERE rolname = 'router') THEN
        CREATE ROLE router LOGIN;
    END IF;
    IF NOT EXISTS (SELECT FROM pg_roles WHERE rolname = 'analyst') THEN
        CREATE ROLE analyst LOGIN;
    END IF;
END
$$;

-- router: the ingestion service. It adds rows and never changes or removes
-- them, and it can't change the schema.
GRANT INSERT ON sensor_readings, sensor_text, commands, rejected_messages TO router;
GRANT SELECT, INSERT ON series TO router;

-- analyst: Grafana and ad-hoc analysis. Read-only, and limited so that a heavy
-- query can't starve the hub. work_mem stays at the server default.
GRANT SELECT ON ALL TABLES IN SCHEMA public TO analyst;
ALTER DEFAULT PRIVILEGES IN SCHEMA public GRANT SELECT ON TABLES TO analyst;
ALTER ROLE analyst CONNECTION LIMIT 3;
ALTER ROLE analyst SET statement_timeout = '60s';

-- Only the router needs temporary tables (its staging tables for COPY). By
-- default every role may create them, which would let analyst write to disk.
DO $$
BEGIN
    EXECUTE format('REVOKE TEMPORARY ON DATABASE %I FROM PUBLIC', current_database());
    EXECUTE format('GRANT TEMPORARY ON DATABASE %I TO router', current_database());
END
$$;
