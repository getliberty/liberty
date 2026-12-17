import type { QueryClient } from "@tanstack/react-query";
import { askedRows } from "@/features/paging";
import {
  hookAttemptsOptions,
  hookAttemptsQueryKey,
  hookListOptions,
  hookMessagesOptions,
  hookMessagesQueryKey,
} from "@/generated/@tanstack/react-query.gen";
import type { Client } from "@/generated/client";

/** Refresh every visible log query for just this webhook, including expanded message histories.
 * Matching by hook also marks older cached pages stale without fetching them eagerly. */
export function refreshDeliveries(
  queryClient: QueryClient,
  client: Client,
  project: string,
  hook: string,
) {
  const scope = { client, body: { project, hook } };
  return Promise.all(
    [hookAttemptsQueryKey(scope), hookMessagesQueryKey(scope)].map((queryKey) =>
      queryClient.invalidateQueries({ queryKey }),
    ),
  );
}

/** Delivery log rows shown per page. */
export const logPage = 10;

/** A project's webhooks, oldest first: the command answers them all at once. */
export function hooks(client: Client, project: string) {
  return hookListOptions({ client, body: { project } });
}

/** A webhook's newest message: where its last delivery is. */
export function lastMessage(client: Client, project: string, hook: string) {
  return hookMessagesOptions({ client, body: { project, hook, limit: 1 } });
}

/** One page of a webhook's messages, newest first, with the row that says whether more exist. */
export function messagePage(client: Client, project: string, hook: string, offset: number) {
  return hookMessagesOptions({
    client,
    body: { project, hook, offset, limit: askedRows(logPage) },
  });
}

/**
 * Newest attempts for the selected hook, or for one message on demand. A message is retried
 * twice at most, so the server's default page holds all attempts on a single message.
 */
export function messageAttempts(client: Client, project: string, hook: string, message?: string) {
  return hookAttemptsOptions({
    client,
    body: { project, hook, ...(message === undefined ? { limit: logPage } : { message }) },
  });
}
