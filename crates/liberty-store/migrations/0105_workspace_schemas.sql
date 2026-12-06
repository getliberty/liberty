-- CLI schema deployment and readback (schema-deployment-contract).
-- Decision 2026-12-12-sql-structure-rules, rule 8. Each dataset incarnation
-- owns its manifests. Purging a tombstone drops them via the foreign key.
-- PostgreSQL json preserves the supplied text, including field order.
CREATE TABLE public.workspace_schemas (
    dataset_id int NOT NULL REFERENCES public.datasets(dataset_id) ON DELETE CASCADE,
    schema_id text COLLATE "C" NOT NULL,
    workspace_name text COLLATE "C" NOT NULL,
    title text,
    tag text,
    version text NOT NULL,
    manifest json NOT NULL CHECK (json_typeof(manifest) = 'array'),
    created_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (dataset_id, schema_id)
);
