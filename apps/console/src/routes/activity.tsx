import { useSuspenseInfiniteQuery } from "@tanstack/react-query";
import { createFileRoute } from "@tanstack/react-router";
import { RotateCw } from "lucide-react";
import type { Session } from "@/app/session";
import { hasInstanceAccess, useStanding } from "@/app/shell/section-access";
import { Events } from "@/features/activity/events";
import { activity } from "@/features/activity/queries";
import { requireInstanceAdmin } from "@/features/me/queries";
import { Button } from "@/ui/button";
import { PageHeading, Unavailable } from "./-feedback";

function discard({ api, queryClient }: Session) {
  queryClient.removeQueries({ queryKey: activity(api).queryKey, exact: true });
}

export const Route = createFileRoute("/activity")({
  loader: async ({ context, abortController: { signal } }) => {
    await requireInstanceAdmin(context);
    // An abandoned navigation never enters this route, so onLeave won't run.
    signal.throwIfAborted();
    const cancel = () => discard(context);
    signal.addEventListener("abort", cancel, { once: true });
    try {
      await context.queryClient.fetchInfiniteQuery(activity(context.api));
    } finally {
      signal.removeEventListener("abort", cancel);
    }
  },
  onLeave: ({ context }) => discard(context),
  notFoundComponent: Unavailable,
  component: Activity,
});

function Activity() {
  const standing = useStanding();
  return hasInstanceAccess(standing) ? <ActivityFeed /> : <Unavailable />;
}

function ActivityFeed() {
  const { api, queryClient } = Route.useRouteContext();
  const options = activity(api);
  const query = useSuspenseInfiniteQuery(options);
  if (query.error) throw query.error;

  return (
    <div className="grid gap-6">
      <header className="flex flex-wrap items-end justify-between gap-4">
        <div className="grid max-w-prose gap-1">
          <PageHeading>Management activity</PageHeading>
          <p className="text-muted-foreground">
            Changes and refused requests across this instance. Hover or focus a time for the exact
            moment in UTC. Refresh to see newly committed events.
          </p>
        </div>
        <nav aria-label="Activity pages" className="flex flex-wrap gap-2">
          <Button
            variant="secondary"
            disabled={query.isFetching}
            onClick={() => queryClient.resetQueries({ queryKey: options.queryKey, exact: true })}
          >
            <RotateCw aria-hidden />
            Refresh latest
          </Button>
          {query.hasNextPage && (
            <Button
              variant="secondary"
              disabled={query.isFetching}
              onClick={() => query.fetchNextPage()}
            >
              {query.isFetchingNextPage ? "Loading…" : "Older events"}
            </Button>
          )}
        </nav>
      </header>
      <Events events={query.data} />
    </div>
  );
}
