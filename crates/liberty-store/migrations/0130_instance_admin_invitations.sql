-- A single outstanding capability per address. Revoking the grantor or
-- deleting an existing recipient destroys the capability even if the same
-- identifier is later reused. Management audit rows retain grant history.
SET LOCAL search_path = pg_catalog, public, pg_temp;

CREATE TABLE public.instance_admin_invitations (
  invite_id text COLLATE "C" PRIMARY KEY CHECK (invite_id <> ''),
  email text COLLATE "C" NOT NULL CHECK (email <> ''),
  existing_user text COLLATE "C" REFERENCES public.users(user_id) ON DELETE CASCADE,
  invited_by text COLLATE "C" NOT NULL,
  inviter_kind text GENERATED ALWAYS AS ('user'::text) STORED,
  code_sha256 bytea NOT NULL UNIQUE CHECK (octet_length(code_sha256) = 32),
  expires_at timestamptz NOT NULL,
  FOREIGN KEY (inviter_kind, invited_by)
    REFERENCES public.instance_admins(principal_kind, principal_id) ON DELETE CASCADE
);

CREATE UNIQUE INDEX instance_admin_invitations_email ON public.instance_admin_invitations (lower(email));
CREATE INDEX instance_admin_invitations_inviter ON public.instance_admin_invitations (invited_by);
CREATE INDEX instance_admin_invitations_recipient ON public.instance_admin_invitations (existing_user)
  WHERE existing_user IS NOT NULL;
