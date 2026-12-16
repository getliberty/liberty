import type { InfiniteData } from "@tanstack/react-query";

/**
 * Rows a list view shows per page. Each request asks for one more: that extra row says whether
 * another page exists, so a short or exactly full last page never offers "Load more" and never
 * costs an empty request.
 */
export const listPage = 50;

/** The page size to ask the server for: the rows shown, plus the one that says there is more. */
export const askedRows = (shown: number = listPage) => shown + 1;

/** The rows a page shows: the extra row only says that another page exists. */
export function shownRows<T>(rows: readonly T[], shown: number = listPage) {
  return rows.slice(0, shown);
}

/** Whether rows beyond a page exist: the server answered the extra row. */
export function hasMoreRows(rows: readonly unknown[], shown: number = listPage) {
  return rows.length > shown;
}

/** The cursor after the last shown row, when another page exists. */
export function nextCursor<T, C>(rows: readonly T[], cursor: (row: T) => C, shown = listPage) {
  const last = rows[shown - 1];
  return hasMoreRows(rows, shown) && last !== undefined ? cursor(last) : undefined;
}

/** Every loaded page without its extra row, as the views render them. */
export function shownPages<P extends { result: unknown[] }>(
  data: InfiniteData<P>,
  shown: number = listPage,
): InfiniteData<P> {
  return {
    ...data,
    pages: data.pages.map((page) => ({ ...page, result: shownRows(page.result, shown) })),
  };
}

/**
 * The paging half of a cursor list's infinite query options: the first request's body with the
 * page size, the extra row dropped from what the view sees, and the cursor of the next page.
 */
export function pagedList<P extends { result: unknown[] }, B extends object>(
  body: B,
  cursor: (row: P["result"][number]) => string | undefined,
) {
  return {
    initialPageParam: { body: { ...body, limit: askedRows() } },
    select: (data: InfiniteData<P>) => shownPages(data),
    getNextPageParam: ({ result }: P) => nextCursor(result, cursor),
  };
}
