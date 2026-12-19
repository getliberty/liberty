-- Probes for the WPD §13 claims (`write-path claims`). Not candidate code:
-- each object exists only to make one claim observable, in the bench's own
-- throw-away database.
CREATE SCHEMA liberty_bench_probe;

CREATE TABLE liberty_bench_probe.seen (n bigint PRIMARY KEY);

-- VOLATILE: the SELECT after the lock wait takes a fresh snapshot (claim 3).
CREATE FUNCTION liberty_bench_probe.locked_count(k bigint) RETURNS bigint
LANGUAGE plpgsql VOLATILE AS $$
BEGIN
  PERFORM pg_advisory_xact_lock(k);
  RETURN (SELECT count(*) FROM liberty_bench_probe.seen);
END
$$;

-- STABLE: the same body sees the calling statement's snapshot (the
-- counter-example of claim 3).
CREATE FUNCTION liberty_bench_probe.locked_count_stable(k bigint) RETURNS bigint
LANGUAGE plpgsql STABLE AS $$
BEGIN
  PERFORM pg_advisory_xact_lock(k);
  RETURN (SELECT count(*) FROM liberty_bench_probe.seen);
END
$$;

-- The sequencer's pattern (claim 1): lock, read max, insert max + 1. If a
-- lock were released before the holder's rows became visible, two callers
-- would read the same max and the second insert would hit the primary key.
CREATE FUNCTION liberty_bench_probe.next(k bigint) RETURNS bigint
LANGUAGE plpgsql VOLATILE AS $$
DECLARE
  v bigint;
BEGIN
  PERFORM pg_advisory_xact_lock(k);
  v := (SELECT coalesce(max(n), 0) + 1 FROM liberty_bench_probe.seen);
  INSERT INTO liberty_bench_probe.seen VALUES (v);
  RETURN v;
END
$$;

-- HOT with an expression index (claim 6).
CREATE TABLE liberty_bench_probe.hot (id int PRIMARY KEY, body jsonb NOT NULL, other int NOT NULL)
  WITH (fillfactor = 50);
CREATE INDEX hot_a ON liberty_bench_probe.hot ((body ->> 'a'));
INSERT INTO liberty_bench_probe.hot SELECT g, jsonb_build_object('a', g, 'b', 0), 0 FROM generate_series(1, 100) g;

-- Claim 8: advanced once per row a statement produces, so another session
-- sees (nextval is not transactional) whether the statement still runs.
CREATE SEQUENCE liberty_bench_probe.claim8_progress;
