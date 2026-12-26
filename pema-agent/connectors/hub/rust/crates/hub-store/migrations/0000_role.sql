DO $$
BEGIN
    IF NOT EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'hub_conn_app') THEN
        CREATE ROLE hub_conn_app NOLOGIN NOSUPERUSER NOCREATEDB NOCREATEROLE NOBYPASSRLS;
    END IF;
END $$;

-- The error text of a failed ALTER ROLE quotes the statement, password included, in its context.
DO $$
BEGIN
    EXECUTE format(
        'ALTER ROLE hub_conn_app NOSUPERUSER NOCREATEDB NOCREATEROLE NOBYPASSRLS LOGIN PASSWORD %L',
        current_setting('hub.role_secret')
    );
EXCEPTION WHEN OTHERS THEN
    RAISE EXCEPTION 'cannot set the password of hub_conn_app (SQLSTATE %)', SQLSTATE;
END $$;

REVOKE CONNECT, TEMPORARY ON DATABASE pema_hub_conn FROM PUBLIC;
GRANT CONNECT ON DATABASE pema_hub_conn TO hub_conn_app;
