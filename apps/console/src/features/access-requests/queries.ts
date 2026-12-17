import type { QueryClient } from "@tanstack/react-query";
import { executable } from "@/features/executable";
import { pagedList } from "@/features/paging";
import { changes, invalidateAfterWrite } from "@/features/writes";
import {
  accessRequestApproveMutation,
  accessRequestDeclineMutation,
  accessRequestListInfiniteOptions,
} from "@/generated/@tanstack/react-query.gen";
import type { Client } from "@/generated/client";
import type { AccessRequestList, AccessRequestListResponse } from "@/generated/types.gen";

export function accessRequests(client: Client, project: string) {
  const paging = pagedList<AccessRequestListResponse, AccessRequestList>(
    { project },
    (row) => row.id,
  );
  return {
    ...executable(accessRequestListInfiniteOptions({ client, ...paging.initialPageParam })),
    ...paging,
  };
}

export function approveRequest(client: Client, queryClient: QueryClient) {
  return {
    ...accessRequestApproveMutation({ client }),
    onSuccess: () => invalidateAfterWrite(queryClient, changes.membership),
  };
}

export function declineRequest(client: Client, queryClient: QueryClient) {
  return {
    ...accessRequestDeclineMutation({ client }),
    onSuccess: () => invalidateAfterWrite(queryClient, changes.membership),
  };
}
