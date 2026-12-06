-- GROQ string order is UTF-16 code-unit order, as groq-js compares
-- JavaScript strings (decision 2026-12-04-groq-pushdown-architecture §3
-- rules 1 and 3; the evaluator side is `liberty_value::compare_utf16`).
-- Property-tested equal: `tests/it/query/sort_key.rs`
-- (`utf16_order_bytes_orders_like_compare_utf16`,
-- `groq_sort_key_orders_like_total_compare`).
--
-- Number 0040: 0007-0039 are reserved for other plans
-- (decision 2026-12-04-mgmt-plane-scope, migration numbering rule).
--
-- Maintenance window: the REINDEX at the end holds SHARE on `documents`
-- (no writes) and ACCESS EXCLUSIVE on each rebuilt index until commit.
-- Acceptable before the first release; no CONCURRENTLY here.
--
-- FROZEN: `groq_sort_key` and `utf16_order_bytes` are never replaced in
-- place after this migration. PostgreSQL inlines `groq_sort_key` into
-- every statement and caches index expressions per session, so a later
-- CREATE OR REPLACE would let sessions planned before it keep writing and
-- reading old-format keys with no error. A new key format is a new
-- function (`groq_sort_key_v2`, format byte 0x02) with new indexes built
-- CONCURRENTLY, then the old indexes and function dropped. This migration
-- replaces 0004's key in place only because no release has shipped it.

-- The UTF-8 bytes of `t` with the lead bytes of U+E000..U+FFFF moved above
-- those of astral characters: 0xEE -> 0xF5, 0xEF -> 0xF6. Valid UTF-8 never
-- holds 0xF5/0xF6 and holds 0xEE/0xEF only as lead bytes, so the unsigned
-- byte order of the result is UTF-16 code-unit order. Text without a
-- character in U+E000..U+FFFF is its UTF-8 bytes unchanged. Otherwise each
-- byte becomes a hex pair followed by a space, so a pair can only match
-- at a byte boundary; `decode` skips the spaces.
--
-- IMMUTABLE although `convert_to` is STABLE: converting to UTF-8 in a UTF-8
-- database (asserted by 0001) never changes.
CREATE FUNCTION liberty_sql.utf16_order_bytes(t text) RETURNS bytea
  LANGUAGE sql IMMUTABLE STRICT PARALLEL SAFE
  RETURN CASE
    WHEN t !~ '[\uE000-\uFFFF]' THEN convert_to(t, 'UTF8')
    ELSE decode(
      replace(
        replace(regexp_replace(encode(convert_to(t, 'UTF8'), 'hex'), '(..)', '\1 ', 'g'),
          'ee ', 'f5 '),
        'ef ', 'f6 '),
      'hex')
  END;

-- GROQ's total order (datetime < number < string < boolean < the rest) as
-- bytes, after a format-version byte 0x01 (a later format is a new
-- function with its own byte, see FROZEN above): number 0x02 || float8_sort_bytes,
-- string 0x03 || utf16_order_bytes, boolean 0x04 || 0/1; null, missing
-- (NULL), arrays and objects 0x05 (all equal, so ties keep scan order).
-- Stored documents hold no datetimes, so no key has their rank.
CREATE OR REPLACE FUNCTION liberty_sql.groq_sort_key(v jsonb) RETURNS bytea
  LANGUAGE sql IMMUTABLE PARALLEL SAFE
  RETURN '\x01'::bytea || CASE jsonb_typeof(v)
    WHEN 'number' THEN '\x02'::bytea || liberty_sql.float8_sort_bytes(liberty_sql.groq_number(v))
    WHEN 'string' THEN '\x03'::bytea || liberty_sql.utf16_order_bytes(v #>> '{}')
    WHEN 'boolean' THEN CASE WHEN v = 'true'::jsonb THEN '\x0401'::bytea ELSE '\x0400'::bytea END
    ELSE '\x05'::bytea
  END;

-- Every index over the old key (`index_ddl` indexes an operator created)
-- holds stale entries: rebuild each. An expression index depends on the
-- functions it calls directly (`pg_depend`).
DO $$
DECLARE
  stale regclass;
BEGIN
  FOR stale IN
    SELECT DISTINCT c.oid::regclass
    FROM pg_depend d
    JOIN pg_class c ON c.oid = d.objid AND c.relkind = 'i'
    WHERE d.classid = 'pg_class'::regclass
      AND d.refclassid = 'pg_proc'::regclass
      AND d.refobjid = 'liberty_sql.groq_sort_key(jsonb)'::regprocedure
  LOOP
    EXECUTE format('REINDEX INDEX %s', stale);
  END LOOP;
END
$$;
