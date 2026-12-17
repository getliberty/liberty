import type { QueryClient, UseMutationOptions } from "@tanstack/react-query";
import { type Confirmed, confirmedMutation } from "@/features/confirm/confirm";
import { changes, type Planned, type ReviewRequest, reviewedMutation } from "@/features/writes";
import type { Client } from "@/generated/client";
import { orgCreate, orgDelete, orgUpdate } from "@/generated/sdk.gen";
import type {
  OrgCreate,
  OrgCreated,
  OrgDelete,
  OrgSummary,
  OrgUpdate,
} from "@/generated/types.gen";

export type CreateOrgOutcome = Planned | { kind: "created"; organization: OrgCreated };
export type UpdateOrgOutcome = Planned | { kind: "updated"; organization: OrgSummary };
export type DeleteOrgRequest = Confirmed & OrgDelete;

export function createOrganization(
  client: Client,
  queryClient: QueryClient,
): UseMutationOptions<CreateOrgOutcome, Error, ReviewRequest<OrgCreate>> {
  return reviewedMutation(
    queryClient,
    changes.organizations,
    async (body) => (await orgCreate({ client, body, throwOnError: true })).data,
    (organization): CreateOrgOutcome => ({ kind: "created", organization }),
  );
}

export function updateOrganization(
  client: Client,
  queryClient: QueryClient,
): UseMutationOptions<UpdateOrgOutcome, Error, ReviewRequest<OrgUpdate>> {
  return reviewedMutation(
    queryClient,
    changes.organizations,
    async (body) => (await orgUpdate({ client, body, throwOnError: true })).data,
    (organization): UpdateOrgOutcome => ({ kind: "updated", organization }),
  );
}

export function deleteOrganization(client: Client, queryClient: QueryClient) {
  return confirmedMutation<DeleteOrgRequest>(
    queryClient,
    changes.organizations,
    ({ confirm, ...input }) =>
      orgDelete({ client, body: { input, ...(confirm && { confirm }) }, throwOnError: true }),
  );
}
