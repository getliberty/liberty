-- Scheduled content release publish jobs (M5 block 0010-0019).
--
-- Multi-node safe job table: each scheduler claims due rows with
-- `FOR UPDATE SKIP LOCKED` by setting `claimed_until = now() + claim_ttl`,
-- publishes through `Store::commit` with a transaction id derived from
-- `(release_id, release_rev)`, and deletes the row on success (or records
-- `error.message` on the release document once `attempts` reaches
-- `ReleaseLimits::max_attempts`).
--
-- Unconditional index on `(publish_at, claimed_until)` serves both unclaimed
-- due rows (`claimed_until IS NULL`) and crashed-claim recovery
-- (`claimed_until <= now()`).
--
-- References only `public.datasets` (0001), never higher-numbered tables.
CREATE TABLE public.release_schedules (
  dataset_id    int NOT NULL REFERENCES public.datasets ON DELETE CASCADE,
  release_id    text COLLATE "C" NOT NULL CHECK (release_id <> ''),
  publish_at    timestamptz NOT NULL,
  scheduled_by  text NOT NULL,
  release_rev   text NOT NULL,
  claimed_until timestamptz NULL,
  attempts      int NOT NULL DEFAULT 0 CHECK (attempts >= 0),
  PRIMARY KEY (dataset_id, release_id)
);

CREATE INDEX release_schedules_due
  ON public.release_schedules (publish_at, claimed_until);
