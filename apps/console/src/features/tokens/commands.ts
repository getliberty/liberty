import type { QueryClient, UseMutationOptions } from "@tanstack/react-query";
import { type Confirmed, confirmedMutation } from "@/features/confirm/confirm";
import { changes, type Planned, type ReviewRequest, reviewedMutation } from "@/features/writes";
import type { Client } from "@/generated/client";
import { tokenCreate, tokenDelete } from "@/generated/sdk.gen";
import type { TokenCreate, TokenRobot } from "@/generated/types.gen";

/** A token's secret, held only in the state of the view that created it. */
export type Minted = { robot: TokenRobot; token: string };
export type CreateOutcome = Planned | { kind: "created"; robot: TokenRobot };
export type DeleteRequest = Confirmed & { project: string; robot: string };

/**
 * A token is created twice: a dry run shows the planned audit row, then it applies. The secret
 * goes straight to `reveal`, so the mutation cache only ever holds the robot.
 */
export function createToken(
  client: Client,
  queryClient: QueryClient,
  reveal: (minted: Minted) => void,
): UseMutationOptions<CreateOutcome, Error, ReviewRequest<TokenCreate>> {
  return reviewedMutation(
    queryClient,
    changes.tokens,
    async (body) => (await tokenCreate({ client, body, throwOnError: true })).data,
    ({ token, ...robot }): CreateOutcome => {
      reveal({ robot, token });
      return { kind: "created", robot };
    },
  );
}

export function deleteToken(client: Client, queryClient: QueryClient) {
  return confirmedMutation<DeleteRequest>(queryClient, changes.tokens, ({ confirm, ...input }) =>
    tokenDelete({ client, body: { input, ...(confirm && { confirm }) }, throwOnError: true }),
  );
}
