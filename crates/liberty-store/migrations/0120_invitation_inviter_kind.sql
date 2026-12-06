-- Who issued an invitation, as a principal (decision
-- 2026-12-18-authorization-fixes): accepting re-checks that the inviter
-- still holds a role whose ceiling covers the invited role, so the kind of
-- `invited_by` (a user, a robot or the local operator, as in
-- `audit_events.actor_kind`) is stored beside it. Human review: auth.
--
-- Earlier invitations take the kind their `invite.create` audit row
-- recorded. One without such a row keeps NULL, and accepting it is refused
-- (fail closed): the project's administrators issue it again.
SET LOCAL search_path = pg_catalog, public, pg_temp;

ALTER TABLE public.invitations
  ADD COLUMN invited_by_kind text,
  ADD CONSTRAINT invitations_invited_by_kind_check
    CHECK (invited_by_kind IN ('user', 'robot', 'local_operator'));

UPDATE public.invitations i
   SET invited_by_kind = a.actor_kind
  FROM public.audit_events a
 WHERE a.command = 'invite.create' AND a.outcome = 'applied'
   AND a.target = i.invite_id AND a.actor_id = i.invited_by
   AND a.actor_kind IN ('user', 'robot', 'local_operator');
