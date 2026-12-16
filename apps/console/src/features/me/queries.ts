import { useQuery } from "@tanstack/react-query";
import { notFound } from "@tanstack/react-router";
import type { Session } from "@/app/session";
import { principalMeOptions } from "@/generated/@tanstack/react-query.gen";
import type { Client } from "@/generated/client";

/**
 * Who is signed in, the roles they hold and the reads those open: one read for the role selects,
 * the sidebar and the not-found view.
 */
export function me(client: Client) {
  return principalMeOptions({ client, body: {} });
}

/** Check an instance-only deep link before fetching any restricted records. */
export async function requireInstanceAdmin({ queryClient, api }: Session) {
  const standing = await queryClient.fetchQuery(me(api));
  if (!standing.result.instanceAdmin) throw notFound();
}

/** A failed refresh must never leave cached grants available to the shell. */
export function useCurrentStanding(api: Client) {
  const { data, isError, isPending, refetch } = useQuery({ ...me(api), throwOnError: false });
  return { data: isError ? undefined : data, isError, isPending, refetch };
}
