import { createFileRoute } from "@tanstack/react-router";
import { hasInstanceAccess, useStanding } from "@/app/shell/section-access";
import { requireInstanceAdmin } from "@/features/me/queries";
import { RuntimeMetricsPanel } from "@/features/metrics/metrics-panel";
import { PageHeading, Unavailable } from "./-feedback";

export const Route = createFileRoute("/runtime")({
  loader: ({ context }) => requireInstanceAdmin(context),
  notFoundComponent: Unavailable,
  component: Runtime,
});

function Runtime() {
  const { api } = Route.useRouteContext();
  const standing = useStanding();
  if (!hasInstanceAccess(standing)) return <Unavailable />;
  return (
    <div className="grid min-w-0 gap-6">
      <PageHeading>Runtime telemetry</PageHeading>
      <RuntimeMetricsPanel api={api} />
    </div>
  );
}
