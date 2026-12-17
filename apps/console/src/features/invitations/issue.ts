import type { QueryClient, UseMutationOptions } from "@tanstack/react-query";
import {
  changes,
  type Planned,
  type Reviewed,
  type ReviewRequest,
  reviewedMutation,
} from "@/features/writes";
import type { Client } from "@/generated/client";
import { inviteCreate, inviteReissue } from "@/generated/sdk.gen";
import type { InviteCreate, InviteInvitation, InviteIssued } from "@/generated/types.gen";

/** An accept code, held only in the state of the view that asked for it. */
export type Issued = Omit<InviteIssued, "invitation"> & { invitationId: string };
export type IssueOutcome = Planned | { kind: "issued"; invitation: InviteInvitation };
type Reveal = (issued: Issued) => void;
type Answer = Reviewed<InviteIssued>;

// The code goes straight to the caller, so the mutation cache only ever holds the invitation.
function issued<B>(queryClient: QueryClient, reveal: Reveal, send: (body: B) => Promise<Answer>) {
  return reviewedMutation(queryClient, changes.membership, send, ({ invitation, ...details }) => {
    reveal({ invitationId: invitation.id, ...details });
    return { kind: "issued", invitation } satisfies IssueOutcome;
  });
}

export function createInvite(
  client: Client,
  queryClient: QueryClient,
  reveal: Reveal,
): UseMutationOptions<IssueOutcome, Error, ReviewRequest<InviteCreate>> {
  return issued(
    queryClient,
    reveal,
    async (body: ReviewRequest<InviteCreate>) =>
      (await inviteCreate({ client, body, throwOnError: true })).data,
  );
}

export function reissueInvite(
  client: Client,
  queryClient: QueryClient,
  reveal: Reveal,
): UseMutationOptions<IssueOutcome, Error, { project: string; invite: string }> {
  return issued(
    queryClient,
    reveal,
    async (input: { project: string; invite: string }) =>
      (await inviteReissue({ client, body: { input }, throwOnError: true })).data,
  );
}
