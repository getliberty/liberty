-- Storage spike schema: the candidate for `liberty-store`.
-- Sections are separated by `-- @section <name>`; main.rs runs them at different times
-- (tables before the COPY, indexes after it, because building indexes on a loaded table is
-- much faster than maintaining them row by row).

-- @section tables
DROP TABLE IF EXISTS documents, dataset_seq, transactions CASCADE;

CREATE TABLE documents (
    project    text        NOT NULL,
    dataset    text        NOT NULL,
    id         text        NOT NULL,
    type       text        NOT NULL,
    rev        text        NOT NULL,
    seq        bigint      NOT NULL,
    updated_at timestamptz NOT NULL,
    doc        jsonb       NOT NULL,
    title_tsv  tsvector GENERATED ALWAYS AS (to_tsvector('simple', coalesce(doc->>'title', ''))) STORED,
    PRIMARY KEY (project, dataset, id)
);

CREATE TABLE dataset_seq (
    project text   NOT NULL,
    dataset text   NOT NULL,
    seq     bigint NOT NULL,
    PRIMARY KEY (project, dataset)
);

-- A unique constraint on a partitioned table must contain the partition key, so the brief's
-- PRIMARY KEY (project, dataset, seq) is impossible with RANGE(committed_at) partitioning.
-- Uniqueness of seq is guaranteed by the dataset_seq counter row instead.
CREATE TABLE transactions (
    project      text        NOT NULL,
    dataset      text        NOT NULL,
    seq          bigint      NOT NULL,
    txn_id       uuid        NOT NULL DEFAULT uuidv7(),
    committed_at timestamptz NOT NULL,
    mutations    jsonb       NOT NULL,
    effects      jsonb       NOT NULL,
    PRIMARY KEY (project, dataset, seq, committed_at)
) PARTITION BY RANGE (committed_at);

CREATE TABLE transactions_2026_11 PARTITION OF transactions FOR VALUES FROM ('2026-11-01') TO ('2026-12-01');
CREATE TABLE transactions_2026_12 PARTITION OF transactions FOR VALUES FROM ('2026-12-01') TO ('2027-01-01');
CREATE TABLE transactions_2027_01 PARTITION OF transactions FOR VALUES FROM ('2027-01-01') TO ('2027-02-01');
CREATE TABLE transactions_default PARTITION OF transactions DEFAULT;

-- @section indexes
CREATE INDEX documents_type_updated_idx ON documents (project, dataset, type, updated_at DESC, id);
CREATE INDEX documents_doc_gin_idx ON documents USING gin (doc jsonb_path_ops);
CREATE INDEX documents_title_tsv_idx ON documents USING gin (title_tsv);
