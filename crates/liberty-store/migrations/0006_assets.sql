-- The asset catalog (M4 Task A6; `liberty-store/src/assets/`).
--
-- Bytes are stored once per SHA-256 (`asset_blobs`), but a project sees a
-- blob only through its own claim (`asset_claims`): knowing another
-- project's SHA-1 never gives access to its bytes. Asset *documents*
-- (`sanity.imageAsset`, `sanity.fileAsset`) stay per dataset in `documents`;
-- a blob is served in a dataset only while that dataset has the document and
-- its project has a claim.
--
-- Concurrency (the protocol, `assets/blobs.rs`): claims, `mark_stored` and
-- each garbage-collection phase of one blob run under one transaction-scoped
-- advisory lock keyed by its SHA-256. An upload claims, stores the bytes,
-- marks them stored, then commits its document. GC releases a project's
-- claim only when it is older than the grace period and no asset document of
-- that project names the blob; when no claim remains it marks the blob,
-- deletes the objects outside any transaction, then deletes the row.
CREATE TABLE public.asset_blobs (
  -- The storage key digest (SHA-1 is collision-broken; storage never uses it).
  sha256         bytea PRIMARY KEY CHECK (length(sha256) = 32),
  -- The wire id digest (`image-<sha1>-…`). Unique: two blobs with one SHA-1
  -- are a collision the upload refuses, never a second row.
  sha1           bytea NOT NULL UNIQUE CHECK (length(sha1) = 20),
  size           bigint NOT NULL CHECK (size >= 0),
  -- Image header facts (format, dimensions, orientation), written by the
  -- first claim and never changed; NULL for files.
  probe          json,
  created_at     timestamptz NOT NULL DEFAULT now(),
  -- When an upload confirmed the bytes are in the object store
  -- (`mark_stored`); NULL until then: a claim answers `New` (store them) and
  -- lookups answer `NoBlob`.
  stored_at      timestamptz,
  -- When GC started deleting the objects (phase 1); NULL otherwise. While
  -- set, claims answer `Deleting` and no project has a claim.
  deleting_since timestamptz,
  CHECK (stored_at IS NULL OR deleting_since IS NULL)
);

-- Deletions a crashed sweeper left behind (`gc_abandoned`).
CREATE INDEX asset_blobs_deleting ON public.asset_blobs (deleting_since)
  WHERE deleting_since IS NOT NULL;

-- A project's claim of a blob: what makes the blob visible to it. No
-- cascade from `projects`, as for `datasets`.
CREATE TABLE public.asset_claims (
  project_id   text COLLATE "C" NOT NULL REFERENCES public.projects,
  sha256       bytea NOT NULL REFERENCES public.asset_blobs,
  -- The last upload that claimed it, or the last GC scan that found it
  -- referenced (`assets/gc.rs`).
  last_claimed timestamptz NOT NULL DEFAULT now(),
  -- Blob first: one key serves a project's claim, every claim of a blob
  -- (does any project still claim it) and the foreign key.
  PRIMARY KEY (sha256, project_id)
);

-- The GC scan's keyset order: claimed longest ago first.
CREATE INDEX asset_claims_gc ON public.asset_claims (last_claimed, project_id, sha256);

-- Asset documents by SHA-1, across datasets (the GC liveness check). The
-- expression is the SHA-1 part of `image-<sha1>-<w>x<h>-<ext>` and
-- `file-<sha1>-<ext>`; the view below is its one user.
CREATE INDEX documents_asset_sha1 ON public.documents ((split_part(id, '-', 2) COLLATE "C"))
  WHERE type IN ('sanity.imageAsset', 'sanity.fileAsset');

-- Every claim with whether an asset document in a dataset of the claiming
-- project names its blob: the one home of the liveness test (`assets/gc.rs`
-- reads it; `tests/it/assets/plans.rs` asserts that its statements probe
-- `documents_asset_sha1` per claim).
--
-- A lateral `LIMIT 1` join, not `EXISTS (…)` in the select list: the planner
-- may turn that `EXISTS` into a hashed subplan that reads *every* asset
-- document once per statement, because it costs the subplan by the rows
-- before the caller's `LIMIT`. The lateral join is a nested loop, so a scan
-- of `n` claims makes `n` index probes (each reading the asset documents
-- with that SHA-1, one per dataset at most), `O(n log N)`.
CREATE VIEW public.asset_claim_liveness AS
SELECT c.project_id, c.sha256, c.last_claimed, live.found IS NOT NULL AS referenced
FROM public.asset_claims c
JOIN public.asset_blobs b ON b.sha256 = c.sha256
LEFT JOIN LATERAL (
  SELECT true AS found FROM public.documents d
  JOIN public.datasets ds ON ds.dataset_id = d.dataset_id
  WHERE split_part(d.id, '-', 2) COLLATE "C" = encode(b.sha1, 'hex') COLLATE "C"
    AND d.type IN ('sanity.imageAsset', 'sanity.fileAsset')
    AND ds.project_id = c.project_id
  LIMIT 1
) live ON true;

-- Private-asset mode (opt-in per dataset): `private` serves a dataset's assets
-- only to callers who may read it.
ALTER TABLE public.datasets ADD COLUMN asset_access text NOT NULL DEFAULT 'public'
  CHECK (asset_access IN ('public', 'private'));
