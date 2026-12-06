-- The sort key of a pushed order, computed from one evaluation of its
-- argument (audit `pg/sort-key-double-parse`, PERF-READ step 3).
--
-- `groq_sort_key` (0040) is a SQL function, so PostgreSQL inlines it and
-- copies its argument into each place the body names `v`: a `jsonb` path
-- over the virtual `doc` column is costed as one cheap operator, so the
-- whole document is parsed two or three times per row. A PL/pgSQL function
-- is never inlined: its argument is evaluated once, and `v` inside is a
-- parameter. Measured against the inlined key and a `LATERAL (SELECT
-- d.doc OFFSET 0)` fence in docs/performance.md (PERF-READ).
--
-- FROZEN, as 0040's functions: never replaced in place. NOT STRICT: a
-- missing attribute (NULL) has a key, as in `groq_sort_key`.
--
-- Hidden dependency: `groq_sort_key_exact` calls `groq_sort_key` only
-- inside its PL/pgSQL body, which PostgreSQL does not parse for
-- dependencies, so `pg_depend` records nothing between them and DROP of
-- `groq_sort_key` would succeed and break this function and every index
-- over it at the next call. Retiring `groq_sort_key` must handle
-- `groq_sort_key_exact` and its indexes first (decision
-- 2026-12-05-sort-key-exact-spelling).
CREATE FUNCTION liberty_sql.groq_sort_key_exact(v jsonb) RETURNS bytea
  LANGUAGE plpgsql IMMUTABLE PARALLEL SAFE
  AS $$ BEGIN RETURN liberty_sql.groq_sort_key(v); END $$;

-- Every index `pushdown::index_ddl` built over the inlined key is rebuilt
-- over the new function under its own name, so the planner's new spelling
-- keeps matching it. Same maintenance window as 0040 (no release has
-- shipped an index over the old spelling; no CONCURRENTLY inside the
-- migration's transaction).
CREATE TEMP TABLE m1_inlined_key_indexes ON COMMIT DROP AS
SELECT DISTINCT c.oid::regclass::text AS name, pg_get_indexdef(c.oid) AS def
  FROM pg_depend d
  JOIN pg_class c ON c.oid = d.objid AND c.relkind = 'i'
 WHERE d.classid = 'pg_class'::regclass
   AND d.refclassid = 'pg_proc'::regclass
   AND d.refobjid = 'liberty_sql.groq_sort_key(jsonb)'::regprocedure;
DO $$
DECLARE r record;
BEGIN
  FOR r IN SELECT name, def FROM m1_inlined_key_indexes LOOP
    EXECUTE format('DROP INDEX %s', r.name);
    EXECUTE replace(r.def, 'liberty_sql.groq_sort_key(', 'liberty_sql.groq_sort_key_exact(');
  END LOOP;
END
$$;
