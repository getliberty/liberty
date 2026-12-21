import { type Query, useIsFetching, useQueryClient } from "@tanstack/react-query";
import { useCallback, useSyncExternalStore } from "react";
import { Alert } from "@/ui/alert";
import { Button } from "@/ui/button";

/** A read on screen whose last refresh failed. One that reports its own failures opts out. */
const outdated = (query: Query) =>
  query.state.status === "error" &&
  query.state.data !== undefined &&
  query.observers.some(
    ({ options }) => options.enabled !== false && options.throwOnError !== false,
  );

/** Says that the view shows earlier data because a refresh failed, and offers to try again. */
export function RefreshNotice() {
  const client = useQueryClient();
  const cache = client.getQueryCache();
  const anyOutdated = () => cache.getAll().some(outdated);
  const shown = useSyncExternalStore(
    useCallback((changed) => cache.subscribe(changed), [cache]),
    anyOutdated,
    anyOutdated,
  );
  const fetching = useIsFetching({ predicate: outdated }) > 0;
  if (!shown) return null;
  return (
    <Alert tone="warning" role="status" title="Couldn’t refresh this view" className="mb-5">
      <p>You’re seeing data loaded earlier.</p>
      <Button
        variant="secondary"
        size="sm"
        className="mt-2"
        disabled={fetching}
        onClick={() => client.refetchQueries({ predicate: outdated })}
      >
        {fetching ? "Trying…" : "Try again"}
      </Button>
    </Alert>
  );
}
