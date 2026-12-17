import type { QueryClient, UseMutationOptions } from "@tanstack/react-query";
import { type Confirmed, confirmedMutation } from "@/features/confirm/confirm";
import { changes, type Planned, type ReviewRequest, reviewedMutation } from "@/features/writes";
import type { Client } from "@/generated/client";
import { corsAdd, corsDelete } from "@/generated/sdk.gen";
import type { CorsAdd, CorsOrigin } from "@/generated/types.gen";

export type AddOutcome = Planned | { kind: "added"; origin: CorsOrigin };
export type DeleteRequest = Confirmed & { project: string; id: number };

/** An origin is added twice: a dry run shows the planned audit row, then it applies. */
export function addOrigin(
  client: Client,
  queryClient: QueryClient,
): UseMutationOptions<AddOutcome, Error, ReviewRequest<CorsAdd>> {
  return reviewedMutation(
    queryClient,
    changes.cors,
    async (body) => (await corsAdd({ client, body, throwOnError: true })).data,
    (origin): AddOutcome => ({ kind: "added", origin }),
  );
}

export function deleteOrigin(client: Client, queryClient: QueryClient) {
  return confirmedMutation<DeleteRequest>(queryClient, changes.cors, ({ confirm, ...input }) =>
    corsDelete({ client, body: { input, ...(confirm && { confirm }) }, throwOnError: true }),
  );
}
