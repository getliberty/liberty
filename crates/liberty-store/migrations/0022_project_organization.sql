-- Management plane (plan 2026-12-04-mgmt-plane, task MT1): every project
-- creation names its organization (`NewProject::organization`, the scoped
-- `create_project`), so `projects.organization_id` loses the column default
-- 0020 gave it. Rows keep their organization; the default organization
-- stays (the dev bootstrap, `liberty seed` and the test harnesses name it).
-- Closes code audit row store/default-organization-fallback.

ALTER TABLE public.projects ALTER COLUMN organization_id DROP DEFAULT;
