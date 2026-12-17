import { executable } from "@/features/executable";
import { pagedList } from "@/features/paging";
import {
  orgGetOptions,
  orgListInfiniteOptions,
  orgMemberListInfiniteOptions,
} from "@/generated/@tanstack/react-query.gen";
import type { Client } from "@/generated/client";
import type {
  OrgList,
  OrgListResponse,
  OrgMemberList,
  OrgMemberListResponse,
} from "@/generated/types.gen";

/** The organizations you may read, in id order. */
export function organizations(client: Client) {
  const paging = pagedList<OrgListResponse, OrgList>({}, (row) => row.id);
  return {
    ...executable(orgListInfiniteOptions({ client, ...paging.initialPageParam })),
    ...paging,
  };
}

export function organization(client: Client, organization: string) {
  return orgGetOptions({ client, body: { organization } });
}

/** An organization's members in user id order. */
export function organizationMembers(client: Client, organization: string) {
  const paging = pagedList<OrgMemberListResponse, OrgMemberList>(
    { organization },
    (row) => row.userId,
  );
  return {
    ...executable(orgMemberListInfiniteOptions({ client, ...paging.initialPageParam })),
    ...paging,
  };
}
