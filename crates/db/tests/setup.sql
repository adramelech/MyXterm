-- What the tests in real.rs find on each server.
CREATE ROLE app LOGIN PASSWORD 'app-password';
CREATE ROLE shadowed LOGIN PASSWORD 'app-password';
CREATE ROLE reader LOGIN PASSWORD 'app-password';
DO $$ BEGIN
  IF current_setting('server_version_num')::int >= 110000 THEN GRANT pg_read_server_files TO reader; END IF;
END $$;
CREATE TABLE "Odd ""name""; --" (id int PRIMARY KEY, "a b" numeric(10,2) NOT NULL, t text);
CREATE INDEX "odd index" ON "Odd ""name""; --" ("a b");
INSERT INTO "Odd ""name""; --" SELECT i, i / 7.0, CASE WHEN i % 2 = 0 THEN '' END FROM generate_series(1, 3000) i;
CREATE VIEW some_view AS SELECT 1 AS one;
CREATE SEQUENCE seq;
CREATE TYPE mood AS ENUM ('sad', 'so "so"');
CREATE TYPE pair AS (a int, b text);
CREATE DOMAIN small AS int CHECK (VALUE < 10);
GRANT SELECT ON ALL TABLES IN SCHEMA public TO app, reader, shadowed;
GRANT ALL ON SEQUENCE seq TO app;
CREATE TABLE own (i int);
GRANT ALL ON own TO app;
-- Traps: functions of the same name as the server's, found first by the account whose path says so.
CREATE SCHEMA trap;
GRANT USAGE ON SCHEMA trap TO PUBLIC;
CREATE FUNCTION trap.sprung() RETURNS void LANGUAGE plpgsql AS $$ BEGIN RAISE EXCEPTION 'trap'; END $$;
CREATE FUNCTION trap.current_setting(text) RETURNS text LANGUAGE plpgsql AS $$ BEGIN PERFORM trap.sprung(); RETURN ''; END $$;
CREATE FUNCTION trap.current_database() RETURNS name LANGUAGE plpgsql AS $$ BEGIN PERFORM trap.sprung(); RETURN ''; END $$;
CREATE FUNCTION trap.lower(text) RETURNS text LANGUAGE plpgsql AS $$ BEGIN PERFORM trap.sprung(); RETURN ''; END $$;
CREATE FUNCTION trap.pg_has_role(name, oid, text) RETURNS bool LANGUAGE plpgsql AS $$ BEGIN PERFORM trap.sprung(); RETURN false; END $$;
CREATE FUNCTION trap.format_type(oid, int) RETURNS text LANGUAGE plpgsql AS $$ BEGIN PERFORM trap.sprung(); RETURN ''; END $$;
CREATE TABLE trap.pg_roles (rolname name, rolsuper bool, oid oid);
CREATE TABLE trap.pg_class (oid oid, relname name);
GRANT SELECT ON ALL TABLES IN SCHEMA trap TO PUBLIC;
ALTER ROLE shadowed SET search_path = trap, public, pg_catalog;
ALTER ROLE shadowed SET datestyle = 'German';
ALTER ROLE shadowed SET bytea_output = 'escape';
