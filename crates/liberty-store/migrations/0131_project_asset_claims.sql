-- Bound storage totals by the project's own original objects, in claim order.
SET LOCAL search_path = pg_catalog, public, pg_temp;

CREATE INDEX asset_claims_project ON public.asset_claims (project_id, last_claimed, sha256);
