import { executable } from "@/features/executable";
import { pagedList } from "@/features/paging";
import { inviteListInfiniteOptions } from "@/generated/@tanstack/react-query.gen";
import type { Client } from "@/generated/client";
import type { InviteList, InviteListResponse } from "@/generated/types.gen";

export function invitations(client: Client, project: string) {
  const paging = pagedList<InviteListResponse, InviteList>({ project }, (row) => row.id);
  return {
    ...executable(inviteListInfiniteOptions({ client, ...paging.initialPageParam })),
    ...paging,
  };
}
