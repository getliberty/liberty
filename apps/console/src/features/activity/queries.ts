import type { InfiniteData } from "@tanstack/react-query";
import { executable } from "@/features/executable";
import { askedRows, nextCursor, shownRows } from "@/features/paging";
import { auditListInfiniteOptions } from "@/generated/@tanstack/react-query.gen";
import type { Client } from "@/generated/client";
import type { AuditListResponse } from "@/generated/types.gen";

export const pageSize = 25;

function visibleEvents({ pages }: InfiniteData<AuditListResponse>) {
  return pages.flatMap(({ result }) => shownRows(result, pageSize));
}

// The exclusive cursor is the last displayed event, before the extra row that says there is more.
export function activity(client: Client) {
  const initialPageParam = { body: { limit: askedRows(pageSize) } };
  return {
    ...executable(auditListInfiniteOptions({ client, ...initialPageParam })),
    initialPageParam,
    maxPages: 1,
    select: visibleEvents,
    getNextPageParam: ({ result }: AuditListResponse) =>
      nextCursor(result, (event) => event.eventId, pageSize),
  };
}
