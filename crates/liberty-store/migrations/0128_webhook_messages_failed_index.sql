-- O(cap) index-only scan for `ManageCatalog::queue_health` (`instance.metrics`)
-- counting failed webhook deliveries without scanning retained `success` rows.
SET LOCAL search_path = pg_catalog, public, pg_temp;

CREATE INDEX webhook_messages_failed ON public.webhook_messages (queue_seq)
  WHERE status = 'failure';
