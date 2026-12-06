-- Webhook delivery (decision 2026-12-17-webhook-delivery; task MW4 follow-up).
-- Human review: outbound requests, concurrency.

-- One cursor per dataset with live hooks: the last sequenced transaction
-- (`txn_seq.seq`) whose changes were enqueued. A pass locks the row
-- (`FOR UPDATE SKIP LOCKED`), so one node at a time enqueues a dataset, and
-- advances it in the transaction that inserts the messages: every
-- transaction is enqueued once, and never skipped.
CREATE TABLE public.webhook_cursors (
  dataset_id integer PRIMARY KEY REFERENCES public.datasets ON DELETE CASCADE,
  seq        bigint NOT NULL CHECK (seq >= 0),
  updated_at timestamptz NOT NULL DEFAULT now()
);

-- One message per hook and changed document of a transaction: the payload
-- serialized once, so every attempt sends the same bytes. `queue_seq` is the
-- enqueue order: a hook's pending messages are sent oldest first, one at a
-- time (the head is leased while it is sent). `lease_token` names the worker
-- that holds the lease; a finish without it changes nothing.
CREATE TABLE public.webhook_messages (
  message_id       text COLLATE "C" PRIMARY KEY CHECK (message_id <> ''),
  queue_seq        bigint GENERATED ALWAYS AS IDENTITY UNIQUE,
  webhook_id       text COLLATE "C" NOT NULL REFERENCES public.webhooks ON DELETE CASCADE,
  project_id       text COLLATE "C" NOT NULL,
  dataset_name     text COLLATE "C" NOT NULL,
  document_id      text COLLATE "C" NOT NULL,
  transaction_id   text COLLATE "C" NOT NULL,
  transaction_time timestamptz NOT NULL,
  operation        text NOT NULL CHECK (operation IN ('create', 'update', 'delete')),
  payload          text NOT NULL,
  status           text NOT NULL CHECK (status IN
                     ('queued', 'sending', 'transientFailure', 'success', 'failure', 'canceled')),
  failure_count    integer NOT NULL DEFAULT 0 CHECK (failure_count >= 0),
  result_code      integer,
  next_attempt_at  timestamptz NOT NULL DEFAULT now(),
  lease_token      text COLLATE "C",
  lease_until      timestamptz,
  created_at       timestamptz NOT NULL DEFAULT now(),
  updated_at       timestamptz NOT NULL DEFAULT now(),
  UNIQUE (webhook_id, transaction_id, document_id),
  CHECK ((lease_token IS NULL) = (lease_until IS NULL))
);

-- A hook's unfinished messages in enqueue order: the head of each queue.
CREATE INDEX webhook_messages_pending ON public.webhook_messages (webhook_id, queue_seq)
  WHERE status IN ('queued', 'sending', 'transientFailure');

-- `hooks logs`: a hook's messages, newest first.
CREATE INDEX webhook_messages_by_hook ON public.webhook_messages (webhook_id, queue_seq DESC);

-- Finished messages past retention.
CREATE INDEX webhook_messages_finished ON public.webhook_messages (updated_at)
  WHERE status IN ('success', 'failure', 'canceled');

-- One row per finished attempt. `result_body` holds at most the first
-- `WebhookLimits::response_body_bytes` of the response.
CREATE TABLE public.webhook_attempts (
  attempt_id     text COLLATE "C" PRIMARY KEY CHECK (attempt_id <> ''),
  message_id     text COLLATE "C" NOT NULL REFERENCES public.webhook_messages ON DELETE CASCADE,
  webhook_id     text COLLATE "C" NOT NULL,
  project_id     text COLLATE "C" NOT NULL,
  started_at     timestamptz NOT NULL,
  finished_at    timestamptz NOT NULL DEFAULT now(),
  duration_ms    integer NOT NULL CHECK (duration_ms >= 0),
  result_code    integer,
  failure_reason text CHECK (failure_reason IN ('http', 'network', 'timeout', 'other')),
  result_body    text CHECK (octet_length(result_body) <= 65536)
);

-- `hooks logs`: a hook's attempts, newest first; one message's attempts.
CREATE INDEX webhook_attempts_by_hook ON public.webhook_attempts (webhook_id, started_at DESC);
CREATE INDEX webhook_attempts_by_message ON public.webhook_attempts (message_id, started_at);
