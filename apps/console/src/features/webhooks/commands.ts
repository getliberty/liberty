import type { QueryClient, UseMutationOptions } from "@tanstack/react-query";
import { type Confirmed, confirmedMutation } from "@/features/confirm/confirm";
import { changes, type Planned, type ReviewRequest, reviewedMutation } from "@/features/writes";
import type { Client } from "@/generated/client";
import { hookCreate, hookDelete, hookUpdate } from "@/generated/sdk.gen";
import type { HookCreate, HookHook, HookUpdate } from "@/generated/types.gen";

/** A created webhook's signing secret, held only in the state of the view that created it. */
export type Signed = { hook: HookHook; secret: string };
export type CreateOutcome = Planned | { kind: "created"; hook: HookHook };
export type UpdateOutcome = Planned | { kind: "updated"; hook: HookHook };
export type DeleteRequest = Confirmed & { project: string; hook: string };

/**
 * A typed secret is in a write's variables: a finished write leaves the mutation cache at once
 * (`gcTime: 0`) once its form lets go of it (`useHookDraft`'s `applied`), instead of minutes later.
 */
const forgotten = { gcTime: 0 } as const;

/**
 * A webhook is created twice: a dry run shows the planned audit row, then it applies. The secret
 * the server answers once goes straight to `reveal`, so the mutation cache only holds the hook.
 */
export function createHook(
  client: Client,
  queryClient: QueryClient,
  reveal: (signed: Signed) => void,
): UseMutationOptions<CreateOutcome, Error, ReviewRequest<HookCreate>> {
  return {
    ...forgotten,
    ...reviewedMutation(
      queryClient,
      changes.hooks,
      async (body: ReviewRequest<HookCreate>) =>
        (await hookCreate({ client, body, throwOnError: true })).data,
      ({ secret, ...hook }): CreateOutcome => {
        if (secret) reveal({ hook, secret });
        return { kind: "created", hook };
      },
    ),
  };
}

/** An edit runs as a dry run first, unless `dryRun` is false: enabling and disabling apply at once. */
export function updateHook(
  client: Client,
  queryClient: QueryClient,
): UseMutationOptions<UpdateOutcome, Error, ReviewRequest<HookUpdate>> {
  return {
    ...forgotten,
    ...reviewedMutation(
      queryClient,
      changes.hooks,
      async (body: ReviewRequest<HookUpdate>) =>
        (await hookUpdate({ client, body, throwOnError: true })).data,
      (hook): UpdateOutcome => ({ kind: "updated", hook }),
    ),
  };
}

export function deleteHook(client: Client, queryClient: QueryClient) {
  return confirmedMutation<DeleteRequest>(queryClient, changes.hooks, ({ confirm, ...input }) =>
    hookDelete({ client, body: { input, ...(confirm && { confirm }) }, throwOnError: true }),
  );
}
