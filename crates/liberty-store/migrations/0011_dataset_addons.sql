-- Addon datasets (M5 block 0010-0019, plan Q16).
--
-- M5 owns its own dataset-addon table rather than altering `public.datasets`
-- (only the management block may change `datasets` columns, decision
-- 2026-12-04-mgmt-plane-scope "Migration blocks").
--
-- `UNIQUE (addon_for, profile)` enforces Sanity's one-comments-addon-per-parent
-- limit (`dataset profile "comments" ... would exceed the limit`, WP §9.1).
CREATE TABLE public.dataset_addons (
  dataset_id int PRIMARY KEY REFERENCES public.datasets ON DELETE CASCADE,
  profile    text COLLATE "C" NOT NULL CHECK (profile IN ('comments')),
  addon_for  int NOT NULL REFERENCES public.datasets ON DELETE CASCADE,
  CHECK (dataset_id <> addon_for),
  UNIQUE (addon_for, profile)
);

-- Postgres CHECK constraints cannot subquery `public.datasets`, so a trigger
-- enforces that an addon dataset and its parent belong to the same project.
-- Missing dataset rows fall through (`RETURN NEW`) so PostgreSQL raises
-- `23503` (`foreign_key_violation`) rather than masking them as `23514`.
CREATE FUNCTION liberty_sql.dataset_addons_same_project() RETURNS trigger
LANGUAGE plpgsql
SET search_path = pg_catalog, pg_temp
AS $$
DECLARE
  addon_project  text;
  parent_project text;
BEGIN
  SELECT project_id INTO addon_project
    FROM public.datasets
   WHERE dataset_id = NEW.dataset_id;
  SELECT project_id INTO parent_project
    FROM public.datasets
   WHERE dataset_id = NEW.addon_for;
  IF addon_project IS NULL OR parent_project IS NULL THEN
    RETURN NEW;
  END IF;
  IF addon_project <> parent_project THEN
    RAISE EXCEPTION 'addon dataset % and parent dataset % must belong to the same project',
      NEW.dataset_id, NEW.addon_for
      USING ERRCODE = 'check_violation';
  END IF;
  RETURN NEW;
END
$$;

CREATE TRIGGER dataset_addons_same_project
  BEFORE INSERT OR UPDATE ON public.dataset_addons
  FOR EACH ROW EXECUTE FUNCTION liberty_sql.dataset_addons_same_project();
