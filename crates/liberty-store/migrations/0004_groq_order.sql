-- GROQ number conversion and total order in SQL, for pushed-down comparisons
-- and `order()`. Mirrors `liberty_groq` (`Value::Number` from JSON and
-- `total_compare`); property-tested against them (task R2).

-- A JSON number as the f64 JavaScript would parse it (correctly rounded;
-- beyond f64::MAX → ±Infinity, below the smallest subnormal → 0); NULL for
-- anything that is not a number. jsonb numbers are exact `numeric`s without
-- a negative zero. `numeric::float8` raises on overflow and underflow, so
-- both limits are tested first.
CREATE FUNCTION liberty_sql.groq_number(v jsonb) RETURNS float8
  LANGUAGE sql IMMUTABLE STRICT PARALLEL SAFE
  RETURN CASE
    WHEN jsonb_typeof(v) <> 'number' THEN NULL
    -- The common case, far from both limits.
    WHEN abs((v #>> '{}')::numeric) BETWEEN 1e-300 AND 1e300 THEN (v #>> '{}')::numeric::float8
    WHEN (v #>> '{}')::numeric = 0 THEN 0
    -- Rounds to infinity: at or above f64::MAX + half an ulp (2^1024 - 2^970).
    WHEN abs((v #>> '{}')::numeric) >= power(2::numeric, 1024) - power(2::numeric, 970)
      THEN sign((v #>> '{}')::numeric)::float8 * 'Infinity'::float8
    -- Rounds to zero: at or below half the smallest subnormal (2^-1075).
    WHEN abs((v #>> '{}')::numeric) * power(2::numeric, 1075) <= 1 THEN 0
    ELSE (v #>> '{}')::numeric::float8
  END;

-- 8 bytes whose unsigned byte order is the numeric order of `x` (-0 = +0):
-- the IEEE bits with the sign bit set for positives, all bits flipped for
-- negatives.
CREATE FUNCTION liberty_sql.float8_sort_bytes(x float8) RETURNS bytea
  LANGUAGE sql IMMUTABLE STRICT PARALLEL SAFE
  RETURN (
    SELECT int8send(CASE WHEN bits < 0 THEN ~bits ELSE bits | (-9223372036854775808)::bigint END)
    FROM (SELECT ('x' || encode(float8send(x + 0.0::float8), 'hex'))::bit(64)::bigint AS bits) AS ieee
  );

-- GROQ's total order (datetime < number < string < boolean < the rest) as
-- bytes: number 0x02 || float8_sort_bytes, string 0x03 || UTF-8 bytes,
-- boolean 0x04 || 0/1; null, missing (NULL), arrays and objects 0x05 (all
-- equal, so ties keep scan order). 0x01 is reserved for datetimes, which
-- stored documents cannot contain.
--
-- IMMUTABLE although `convert_to` is STABLE: converting to UTF-8 in a UTF-8
-- database (asserted by 0001) never changes.
CREATE FUNCTION liberty_sql.groq_sort_key(v jsonb) RETURNS bytea
  LANGUAGE sql IMMUTABLE PARALLEL SAFE
  RETURN CASE jsonb_typeof(v)
    WHEN 'number' THEN '\x02'::bytea || liberty_sql.float8_sort_bytes(liberty_sql.groq_number(v))
    WHEN 'string' THEN '\x03'::bytea || convert_to(v #>> '{}', 'UTF8')
    WHEN 'boolean' THEN CASE WHEN v = 'true'::jsonb THEN '\x0401'::bytea ELSE '\x0400'::bytea END
    ELSE '\x05'::bytea
  END;
