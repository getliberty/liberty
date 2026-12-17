import { executable } from "@/features/executable";
import { pagedList } from "@/features/paging";
import { tokenListInfiniteOptions } from "@/generated/@tanstack/react-query.gen";
import type { Client } from "@/generated/client";
import type { TokenList, TokenListResponse } from "@/generated/types.gen";

/** A project's API tokens in id order, without their secrets. */
export function tokens(client: Client, project: string) {
  const paging = pagedList<TokenListResponse, TokenList>({ project }, (row) => row.id);
  return {
    ...executable(tokenListInfiniteOptions({ client, ...paging.initialPageParam })),
    ...paging,
  };
}
