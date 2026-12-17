import type { QueryClient, UseMutationOptions } from "@tanstack/react-query";
import { type Confirmed, confirmedMutation } from "@/features/confirm/confirm";
import {
  type Changes,
  changes,
  type Planned,
  type Reviewed,
  type ReviewRequest,
  reviewedMutation,
} from "@/features/writes";
import type { Client } from "@/generated/client";
import {
  memberRemove,
  memberSetRole,
  orgMemberRemove,
  orgMemberSetRole,
} from "@/generated/sdk.gen";
import type { MemberSetRole, MemberSummary, OrgMemberSetRole } from "@/generated/types.gen";

/** A member of a project or an organization: the same shape in both. */
export type Member = MemberSummary;
export type RoleOutcome = Planned | { kind: "changed"; member: Member };
export type RoleMutation<I> = UseMutationOptions<RoleOutcome, Error, ReviewRequest<I>>;
export type RemoveRequest = Confirmed & { project: string; user: string };
export type OrganizationRemoveRequest = Confirmed & { organization: string; user: string };

/** A role change runs twice: a dry run shows the planned audit row, then it applies. */
function roleMutation<I>(
  queryClient: QueryClient,
  changed: Changes,
  send: (body: ReviewRequest<I>) => Promise<Reviewed<Member>>,
): RoleMutation<I> {
  return reviewedMutation(
    queryClient,
    changed,
    send,
    (member): RoleOutcome => ({ kind: "changed", member }),
  );
}

export function setRoleMutation(client: Client, queryClient: QueryClient) {
  return roleMutation<MemberSetRole>(queryClient, changes.membership, async (body) => {
    const { data } = await memberSetRole({ client, body, throwOnError: true });
    return data;
  });
}

export function setOrganizationRoleMutation(client: Client, queryClient: QueryClient) {
  return roleMutation<OrgMemberSetRole>(queryClient, changes.organizationMembers, async (body) => {
    const { data } = await orgMemberSetRole({ client, body, throwOnError: true });
    return data;
  });
}

export function removeMutation(client: Client, queryClient: QueryClient) {
  return confirmedMutation<RemoveRequest>(
    queryClient,
    changes.membership,
    ({ confirm, ...input }) =>
      memberRemove({ client, body: { input, ...(confirm && { confirm }) }, throwOnError: true }),
  );
}

export function removeOrganizationMemberMutation(client: Client, queryClient: QueryClient) {
  return confirmedMutation<OrganizationRemoveRequest>(
    queryClient,
    changes.organizationMembers,
    ({ confirm, ...input }) =>
      orgMemberRemove({ client, body: { input, ...(confirm && { confirm }) }, throwOnError: true }),
  );
}
