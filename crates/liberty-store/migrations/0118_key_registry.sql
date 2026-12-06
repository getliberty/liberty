-- Key-encryption key registry and the key id of every sealed value
-- (decision 2026-12-18-key-registry-rewrap; plan task MB3).
-- Human review: secrets, concurrency.
--
-- The key material stays in the operator's key file (`LIBERTY_KEY_FILE`);
-- the database records which key is in which state:
--   active   - the one key new values are sealed with (the key file's last);
--   retiring - still opens what it sealed; the re-wrap job moves those
--              values to the active key;
--   retired  - seals and opens nothing; may be removed from the key file.
-- A sealed value names its key in its header (format version 1,
-- `liberty-manage/src/secrets/sealed.rs`); generated columns expose it, and
-- a foreign key to `(key_id, sealable)` makes two promises the database
-- keeps: no value is stored under an unregistered or retired key, and no key
-- is retired while a value is still sealed with it (retiring a key changes
-- `sealable`, a referenced column, so the foreign key refuses it and the
-- row lock it takes serializes it against concurrent seals).
SET LOCAL search_path = pg_catalog, public, pg_temp;

-- `key_registry` has had no writer before this migration; the renames keep
-- any hand-made row meaningful.
ALTER TABLE public.key_registry DROP CONSTRAINT key_registry_state_check;
DROP INDEX public.key_registry_one_primary;
UPDATE public.key_registry
   SET state = CASE state WHEN 'primary' THEN 'active' WHEN 'active' THEN 'retiring' ELSE state END;
ALTER TABLE public.key_registry
  ADD CONSTRAINT key_registry_state_check CHECK (state IN ('active', 'retiring', 'retired')),
  ADD COLUMN state_changed_at timestamptz NOT NULL DEFAULT now(),
  ADD COLUMN sealable boolean NOT NULL GENERATED ALWAYS AS (state <> 'retired') STORED,
  ADD CONSTRAINT key_registry_sealable UNIQUE (key_id, sealable);
CREATE UNIQUE INDEX key_registry_one_active ON public.key_registry ((true)) WHERE state = 'active';

-- The key id in the header of a format-version-1 sealed value:
-- `version (1) ‖ id length n (1) ‖ id (n, ASCII)`. Key ids are segment ids
-- (`[A-Za-z0-9_-]`), which `escape` encodes as themselves. Any other version
-- is refused, so no value can slip past the foreign key with a NULL id.
CREATE FUNCTION liberty_sql.sealed_key_id(sealed bytea) RETURNS text
LANGUAGE plpgsql IMMUTABLE STRICT PARALLEL SAFE
SET search_path = pg_catalog, pg_temp
AS $$
BEGIN
  IF length(sealed) < 3 OR get_byte(sealed, 0) <> 1 OR get_byte(sealed, 1) = 0
     OR length(sealed) < 2 + get_byte(sealed, 1) THEN
    RAISE EXCEPTION 'sealed value has no format-version-1 key id header'
      USING ERRCODE = 'invalid_binary_representation';
  END IF;
  RETURN encode(substring(sealed FROM 3 FOR get_byte(sealed, 1)), 'escape');
END
$$;

ALTER TABLE public.webhooks
  ADD COLUMN secret_key_id text COLLATE "C"
    GENERATED ALWAYS AS (liberty_sql.sealed_key_id(secret_sealed)) STORED,
  ADD COLUMN headers_key_id text COLLATE "C"
    GENERATED ALWAYS AS (liberty_sql.sealed_key_id(headers_sealed)) STORED,
  -- The `sealable` side of both foreign keys: a stored value needs a key
  -- that can still open it.
  ADD COLUMN sealed_by_sealable boolean NOT NULL GENERATED ALWAYS AS (true) STORED;

-- Values sealed before this migration name keys nobody registered: they
-- become retiring, so the re-wrap job moves them once a key is active.
INSERT INTO public.key_registry (key_id, state)
SELECT key_id, 'retiring'
  FROM (SELECT secret_key_id AS key_id FROM public.webhooks
        UNION SELECT headers_key_id FROM public.webhooks) AS used
 WHERE key_id IS NOT NULL
ON CONFLICT (key_id) DO NOTHING;

ALTER TABLE public.webhooks
  ADD CONSTRAINT webhooks_secret_key_fkey FOREIGN KEY (secret_key_id, sealed_by_sealable)
    REFERENCES public.key_registry (key_id, sealable),
  ADD CONSTRAINT webhooks_headers_key_fkey FOREIGN KEY (headers_key_id, sealed_by_sealable)
    REFERENCES public.key_registry (key_id, sealable);

-- The re-wrap job's scan, the per-key counts of `key.list` and the foreign
-- keys' checks when a key is retired.
CREATE INDEX webhooks_secret_key ON public.webhooks (secret_key_id) WHERE secret_key_id IS NOT NULL;
CREATE INDEX webhooks_headers_key ON public.webhooks (headers_key_id) WHERE headers_key_id IS NOT NULL;

-- Background jobs audit their own changes (the key re-wrap job): actor kind
-- `system` with front end `worker`. Only the management service writes the
-- log, through the store's one scope issuer.
ALTER TABLE public.audit_events
  DROP CONSTRAINT audit_events_actor_kind_check,
  ADD CONSTRAINT audit_events_actor_kind_check
    CHECK (actor_kind IN ('user', 'robot', 'local_operator', 'system')),
  DROP CONSTRAINT audit_events_front_end_check,
  ADD CONSTRAINT audit_events_front_end_check CHECK (front_end IN ('http', 'cli', 'mcp', 'worker'));
