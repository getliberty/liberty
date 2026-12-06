-- The transaction log (write-path design D*, §5): insert-only tables, written
-- in the commit (txn_index, txn_log, txn_pending) or by the sequencer
-- (txn_seq). M1 reads none of them; seed import writes them like any commit.

-- One row per committed transaction: transactionId uniqueness, and revision
-- lookups that need no sequence number.
CREATE TABLE public.txn_index (
  dataset_id   int NOT NULL REFERENCES public.datasets ON DELETE CASCADE,
  txn_id       text COLLATE "C" NOT NULL,
  committed_at timestamptz NOT NULL,   -- = `_updatedAt` of the transaction
  hint_lsn     pg_lsn NOT NULL,        -- pg_current_wal_insert_lsn() as the last statement
  doc_ids      text[] COLLATE "C" NOT NULL,
  prev_revs    text[] NOT NULL,        -- '' = the document did not exist before
  PRIMARY KEY (dataset_id, txn_id),
  CONSTRAINT one_prev_rev_per_doc CHECK (cardinality(doc_ids) = cardinality(prev_revs))
);
CREATE INDEX txn_index_doc ON public.txn_index USING gin (doc_ids);

-- The stamping queue: inserted by the writer, deleted by the sequencer.
CREATE TABLE public.txn_pending (
  dataset_id int NOT NULL REFERENCES public.datasets ON DELETE CASCADE,
  hint_lsn   pg_lsn NOT NULL,
  txn_id     text COLLATE "C" NOT NULL,
  PRIMARY KEY (dataset_id, hint_lsn, txn_id)
) WITH (autovacuum_vacuum_scale_factor = 0, autovacuum_vacuum_threshold = 1000,
        autovacuum_vacuum_cost_delay = 0);

-- The commit order: append-only; the next seq is max(seq) + 1 under the
-- sequencer's advisory lock.
CREATE TABLE public.txn_seq (
  dataset_id int NOT NULL REFERENCES public.datasets ON DELETE CASCADE,
  seq        bigint NOT NULL,
  txn_id     text COLLATE "C" NOT NULL,
  PRIMARY KEY (dataset_id, seq),
  UNIQUE (dataset_id, txn_id)
);

-- The payload: the mutations as received and the mendoza effects per
-- document. `json`, not `jsonb`: documents inside keep their key order.
CREATE TABLE public.txn_log (
  dataset_id   int NOT NULL REFERENCES public.datasets ON DELETE CASCADE,
  txn_id       text COLLATE "C" NOT NULL,
  committed_at timestamptz NOT NULL,
  author       text,
  mutations    json COMPRESSION lz4 NOT NULL,
  effects      json COMPRESSION lz4 NOT NULL,
  PRIMARY KEY (dataset_id, txn_id, committed_at)
) PARTITION BY RANGE (committed_at);
CREATE TABLE public.txn_log_default PARTITION OF public.txn_log DEFAULT;
