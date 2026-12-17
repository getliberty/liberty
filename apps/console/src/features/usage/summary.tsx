import { Link } from "@tanstack/react-router";
import { ArrowUpRight } from "lucide-react";
import { useStanding } from "@/app/shell/section-access";
import { projectSection } from "@/app/shell/sections";
import { readAccess } from "@/features/me/access";
import { average, reading, series, windows } from "@/features/metrics/series";
import type { Client } from "@/generated/client";
import type { ProjectSummary } from "@/generated/types.gen";
import { useUsage } from "./queries";

const usage = projectSection("/projects/$projectId/usage");
export function UsageSummary({ api, project }: { api: Client; project: ProjectSummary }) {
  const standing = useStanding();
  const access = readAccess(
    standing.data?.result,
    { project: project.id, organization: project.organizationId },
    usage.read,
  );
  const allowed = !standing.isError && access.kind === "allowed";
  const metric = "requests";
  const window = "day";
  const { view } = useUsage(api, { project: project.id, window, metric }, allowed);
  if (!allowed) return null;
  const value = view.status === "ready" ? average(view.result.points) : null;
  return (
    <Link
      to={usage.to}
      params={{ projectId: project.id }}
      className="group flex flex-wrap items-center gap-3 rounded-lg border px-4 py-3 text-[0.8125rem] transition-colors hover:bg-muted/50"
    >
      <usage.icon aria-hidden className="size-4 text-brand" />
      <span className="font-medium">HTTP requests · {windows[window]}</span>
      <span className="tabular-nums text-muted-foreground">
        {value !== null
          ? `${reading(value, series[metric].unit)} average`
          : view.status === "pending"
            ? "Loading…"
            : view.status === "disabled"
              ? "Metrics not connected"
              : view.status === "empty"
                ? "No API readings yet"
                : "History unavailable"}
      </span>
      <span className="ml-auto inline-flex items-center gap-1 font-medium group-hover:text-brand">
        View usage
        <ArrowUpRight aria-hidden className="size-3.5" />
      </span>
    </Link>
  );
}
