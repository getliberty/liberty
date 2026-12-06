-- The length of a value's sort key, so an index can hold only the keys
-- that fit in a B-tree row (audit `store/long-sort-key-index`, decision
-- 2026-12-05-long-sort-key-split).
--
-- `pushdown::index_ddl` builds, per indexed `jsonb` order key, one partial
-- index on the key `WHERE groq_sort_key_bytes(e) <= bound` and one on the
-- id `WHERE groq_sort_key_bytes(e) > bound`; the bound and its derivation
-- live in `pushdown::long_key` (one home), not here. An operator over the
-- length (not a boolean function) lets PostgreSQL estimate each branch from
-- the expression statistics `index_ddl` also creates: a bare boolean
-- function is always estimated at one third of the rows.
--
-- Computed without building the key (3x cheaper per call, measured in
-- docs/performance.md): 0040's format is the format byte 0x01 and a tag
-- byte, then 8 bytes for a number, 1 for a boolean, the string's UTF-8
-- length for a string (`utf16_order_bytes` swaps lead bytes, never the
-- count) and nothing otherwise. A test holds it equal to
-- `octet_length(groq_sort_key(v))` for every value kind.
--
-- FROZEN, as 0040's and 0041's functions: never replaced in place (an
-- index predicate over it would hold rows a new body classifies
-- differently). IMMUTABLE (index predicates) and never NULL: a missing
-- attribute (NULL) has the 2-byte key of null. PL/pgSQL, so it is never
-- inlined and its argument (a path over the parsed body) is evaluated
-- once.
CREATE FUNCTION liberty_sql.groq_sort_key_bytes(v jsonb) RETURNS integer
  LANGUAGE plpgsql IMMUTABLE PARALLEL SAFE
  AS $$ BEGIN RETURN CASE jsonb_typeof(v)
    WHEN 'string' THEN 2 + octet_length(v #>> '{}')
    WHEN 'number' THEN 10
    WHEN 'boolean' THEN 3
    ELSE 2
  END; END $$;
