import { Link } from "@tanstack/react-router";
import { ChevronRight } from "lucide-react";
import type { ProjectSection } from "@/app/shell/sections";
import { datasetAnchor } from "@/features/datasets/anchor";
import { formatBytes } from "@/features/metrics/format";
import { count } from "@/features/overview/counts";
import type { Overview } from "@/features/overview/queries";

type Row = { label: string; value: string; to: ProjectSection["to"]; hash?: string };

function usageRows({ members, tokens, webhooks }: Overview) {
  const rows: Row[] = [];
  if (members)
    rows.push({
      label: "Direct members",
      value: count(members.direct),
      to: "/projects/$projectId/members",
    });
  if (tokens != null)
    rows.push({ label: "API tokens", value: count(tokens), to: "/projects/$projectId/tokens" });
  if (webhooks) {
    rows.push({
      label: "Enabled webhooks",
      value: count(webhooks.live),
      to: "/projects/$projectId/webhooks",
    });
    rows.push({
      label: "Queued deliveries",
      value: count(webhooks.pending),
      to: "/projects/$projectId/webhooks",
    });
  }
  return rows;
}

function storageRows({ storage }: Overview): Row[] {
  if (!storage) return [];
  const to = "/projects/$projectId/datasets";
  return [
    { label: "Datasets", value: count(storage.datasets), to },
    { label: "Documents", value: count(storage.documents), to },
    { label: "Unique assets", value: count(storage.assets), to },
    {
      label: "Original size",
      value:
        storage.originalBytes == null ? "Over count limit" : formatBytes(storage.originalBytes),
      to,
    },
  ];
}

export function CurrentUsage({ overview, project }: { overview: Overview; project: string }) {
  const documents: Row[] = (overview.datasets ?? []).map((dataset) => ({
    label: dataset.name,
    value: count(dataset.documents),
    to: "/projects/$projectId/datasets",
    hash: datasetAnchor(dataset.name),
  }));
  const sections = [
    {
      heading: "Project storage",
      items: storageRows(overview),
      note: "Shared files count once across forks. Assets include files awaiting cleanup.",
    },
    { heading: "Current resources", items: usageRows(overview) },
    {
      heading: "Documents in recent datasets",
      items: documents,
      note: "Includes drafts and versions. A + marks a lower bound.",
    },
  ].filter((section) => section.items.length);
  if (!sections.length) return null;
  return (
    <div className="grid gap-5 @2xl:grid-cols-2 @2xl:gap-6 @4xl:grid-cols-[repeat(auto-fit,minmax(16rem,1fr))]">
      {sections.map(({ heading, items, note }) => {
        return (
          <section key={heading} className="grid min-w-0 content-start gap-2">
            <h3 className="text-sm font-semibold tracking-tight">{heading}</h3>
            <dl className="divide-y border-y">
              {items.map((row) => (
                <div
                  key={row.label}
                  className="group relative flex min-h-11 items-center gap-3 text-[0.8125rem]"
                >
                  <dt className="min-w-0 flex-1 truncate">
                    <Link
                      className="after:absolute after:inset-0 group-hover:text-brand"
                      to={row.to}
                      hash={row.hash}
                      params={{ projectId: project }}
                    >
                      {row.label}
                    </Link>
                  </dt>
                  <dd className="flex items-center gap-3 font-medium tabular-nums">
                    {row.value}
                    <ChevronRight aria-hidden className="size-3.5 text-muted-foreground" />
                  </dd>
                </div>
              ))}
            </dl>
            {note && <p className="text-xs text-muted-foreground">{note}</p>}
          </section>
        );
      })}
    </div>
  );
}
