-- Catalog: projects, datasets and per-user key-value settings.
--
-- Text that identifies or orders anything is COLLATE "C": byte order, which in
-- UTF-8 is Unicode code point order, the order GROQ compares strings in.
-- That equivalence needs a UTF-8 database, so refuse any other.
DO $$
BEGIN
  IF current_setting('server_encoding') <> 'UTF8' THEN
    RAISE EXCEPTION 'Liberty needs a UTF8 database, found %', current_setting('server_encoding');
  END IF;
END
$$;

-- SQL mirrors of Rust definitions (document ids, GROQ order); each has a
-- property test against its Rust original.
--
-- Not named `liberty`: with the default search_path (`"$user", public`) a
-- schema named like the database role (the dev role is `liberty`) captures
-- every unqualified CREATE, sqlx's `_sqlx_migrations` included. Tables are
-- created as `public.<name>` for the same reason; queries name them
-- unqualified.
CREATE SCHEMA liberty_sql;

CREATE TABLE public.projects (
  project_id   text COLLATE "C" PRIMARY KEY,
  display_name text NOT NULL,
  features     text[] NOT NULL DEFAULT '{}',
  created_at   timestamptz NOT NULL DEFAULT now()
);

CREATE TABLE public.datasets (
  dataset_id  int GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
  project_id  text COLLATE "C" NOT NULL REFERENCES public.projects,
  name        text COLLATE "C" NOT NULL,
  acl_mode    text NOT NULL CHECK (acl_mode IN ('public', 'private', 'custom')),
  description text,
  created_by  text NOT NULL,
  created_at  timestamptz NOT NULL DEFAULT now(),
  UNIQUE (project_id, name)
);

-- `json`, not `jsonb`: values come back exactly as written (key order).
CREATE TABLE public.user_keyvalue (
  user_id    text COLLATE "C" NOT NULL,
  key        text COLLATE "C" NOT NULL,
  value      json NOT NULL,
  updated_at timestamptz NOT NULL DEFAULT now(),
  PRIMARY KEY (user_id, key)
);
