import { fitsBytes, maxLengthOf } from "@/features/contract";
import { executable } from "@/features/executable";
import { pagedList } from "@/features/paging";
import { userListInfiniteOptions } from "@/generated/@tanstack/react-query.gen";
import type { Client } from "@/generated/client";
import type { UserListResponse, UserUserList } from "@/generated/types.gen";

import { vUserUserList } from "@/generated/valibot.gen";

const searchSchema = vUserUserList.entries.search.wrapped;

export function searchError(term: string) {
  if (term.includes("\0")) return "Remove null characters from your search.";
  if (!fitsBytes(searchSchema, term))
    return `Search must be at most ${maxLengthOf(searchSchema)} UTF-8 bytes.`;
  return undefined;
}

export type Account = UserListResponse["result"][number];

export function users(client: Client, search: string, adminsOnly: boolean) {
  const paging = pagedList<UserListResponse, UserUserList>(
    { search: search || undefined, adminsOnly },
    (user) => user.userId,
  );
  return {
    ...executable(userListInfiniteOptions({ client, ...paging.initialPageParam })),
    ...paging,
    // Keep searches and contact details only while the view is open.
    gcTime: 0,
  };
}
