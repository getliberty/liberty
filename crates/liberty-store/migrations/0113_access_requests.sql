-- Access requests: Studio's "request access" (type `access`, a user outside
-- the project) and "ask to edit" (type `role`, a member asking for another
-- role). Decision 2026-12-17-access-requests. The note and request URL are
-- the requester's own text; the audit log never copies them.
-- Note length: `ManagementLimits::MAX_ACCESS_REQUEST_NOTE_CHARS` (Sanity's
-- 150); URL length: `ManagementLimits::MAX_ACCESS_REQUEST_URL_BYTES`.
SET LOCAL search_path = pg_catalog, public, pg_temp;

CREATE TABLE public.access_requests (
  request_id     text COLLATE "C" PRIMARY KEY CHECK (request_id <> ''),
  project_id     text COLLATE "C" NOT NULL
    REFERENCES public.projects (project_id) ON DELETE CASCADE,
  requested_by   text COLLATE "C" NOT NULL
    REFERENCES public.users (user_id) ON DELETE CASCADE,
  type           text NOT NULL CHECK (type IN ('access', 'role')),
  requested_role text COLLATE "C" NULL,
  note           text NULL CHECK (char_length(note) <= 150),
  request_url    text NULL CHECK (octet_length(request_url) <= 8192),
  status         text NOT NULL DEFAULT 'pending'
    CHECK (status IN ('pending', 'accepted', 'declined')),
  created_at     timestamptz NOT NULL DEFAULT now(),
  updated_at     timestamptz NOT NULL DEFAULT now(),
  updated_by     text NOT NULL CHECK (updated_by <> ''),
  CHECK (type = 'access' OR requested_role IS NOT NULL),
  FOREIGN KEY (project_id, requested_role)
    REFERENCES public.roles (project_id, role_name) ON DELETE CASCADE
);

-- At most one pending request per user, project and type: the duplicate
-- check, and the row a stale pending request is renewed on.
CREATE UNIQUE INDEX access_requests_pending
  ON public.access_requests (project_id, requested_by, type)
  WHERE status = 'pending';

-- The requester's own requests, newest first (`/access/requests/me`), and
-- the per-user pending count.
CREATE INDEX access_requests_requester
  ON public.access_requests (requested_by, created_at);

-- A project's requests for its approvers, in id order.
CREATE INDEX access_requests_project
  ON public.access_requests (project_id, request_id);
