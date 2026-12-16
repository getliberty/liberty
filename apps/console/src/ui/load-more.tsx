import { Button } from "./button";

/** What a paged list needs from its query to offer more: a paged query result fits as it is. */
export type Pagination = {
  hasNextPage: boolean;
  isFetching: boolean;
  fetchNextPage: () => unknown;
  error: Error | null;
};

/** The button under a paged list that loads its next page, while there is one. */
export function LoadMore({ query }: { query: Pagination }) {
  if (!query.hasNextPage) return null;
  return (
    <Button
      variant="secondary"
      className="justify-self-start"
      disabled={query.isFetching}
      onClick={() => query.fetchNextPage()}
    >
      {query.isFetching ? "Loading…" : "Load more"}
    </Button>
  );
}
