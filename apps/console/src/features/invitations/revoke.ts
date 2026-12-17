import type { QueryClient } from "@tanstack/react-query";
import { type Confirmed, confirmedMutation } from "@/features/confirm/confirm";
import { changes } from "@/features/writes";
import type { Client } from "@/generated/client";
import { inviteRevoke } from "@/generated/sdk.gen";

export type RevokeRequest = Confirmed & { project: string; invite: string };

export function revokeMutation(client: Client, queryClient: QueryClient) {
  return confirmedMutation<RevokeRequest>(
    queryClient,
    changes.membership,
    ({ project, invite, confirm }) =>
      inviteRevoke({
        client,
        body: { input: { project, invite }, ...(confirm && { confirm }) },
        throwOnError: true,
      }),
  );
}
