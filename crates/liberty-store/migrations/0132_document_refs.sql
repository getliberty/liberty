-- The documents a document references, for the optional `references()`
-- index (`liberty index create "references()"`, `pushdown::DocumentIndex`).
--
-- Every string `_ref` at any depth, weak ones too, hashed with the dataset
-- as seed: eight bytes per reference whatever its length (a GIN key is
-- bounded, a `_ref` is not), and a dataset only finds its own. The hash
-- makes the result a superset (a collision, a `_ref` below another), which
-- the evaluator checks again.
--
-- FROZEN once an index is built over it: never replaced in place. The cost
-- says that it parses the whole body, so a plan reads the index instead.
CREATE FUNCTION liberty_sql.document_refs(p_dataset_id int, p_body text) RETURNS bigint[]
  LANGUAGE sql IMMUTABLE STRICT PARALLEL SAFE COST 1000
  RETURN coalesce(
    (SELECT array_agg(DISTINCT hashtextextended(ref.id #>> '{}', p_dataset_id))
       FROM jsonb_path_query(p_body::jsonb, '$.**._ref ? (@.type() == "string")') AS ref(id)),
    '{}'::bigint[]
  );
