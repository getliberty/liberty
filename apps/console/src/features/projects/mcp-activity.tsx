import { useQuery } from "@tanstack/react-query";
import { Link } from "@tanstack/react-router";
import { RotateCw, ScrollText } from "lucide-react";
import { useState } from "react";
import { Events } from "@/features/activity/events";
import { executable } from "@/features/executable";
import { auditListOptions } from "@/generated/@tanstack/react-query.gen";
import type { Client } from "@/generated/client";
import type { AuditAuditSummary } from "@/generated/types.gen";
import { Button } from "@/ui/button";
import { Card } from "@/ui/card";
import { ChoiceGroup } from "@/ui/choice-group";
import { EmptyState } from "@/ui/empty-state";
import { SkeletonOutline } from "@/ui/skeleton";

type ActivityScope = "mcp" | "all";

const ACTIVITY_LIMIT = 25;

const scopeOptions: readonly { id: ActivityScope; label: string }[] = [
  { id: "mcp", label: "MCP & policy" },
  { id: "all", label: "All recent" },
];

/** Keeps MCP transport calls and Content MCP policy changes when focused on agent activity. */
export function filterMcpEvents(
  events: readonly AuditAuditSummary[],
  scope: ActivityScope,
): AuditAuditSummary[] {
  if (scope === "all") return [...events];
  return events.filter(
    (event) =>
      event.frontEnd === "mcp" || (event.command?.startsWith("project.content_policy") ?? false),
  );
}

/**
 * Recent MCP and management activity card on the project MCP settings page.
 * Only queries `audit.list` when the caller is an instance administrator so non-admin
 * project members never trigger unauthorized audit requests.
 */
export function McpActivityCard(props: { api: Client; isInstanceAdmin: boolean }) {
  const { api, isInstanceAdmin } = props;
  const [scope, setScope] = useState<ActivityScope>("mcp");
  const query = useQuery({
    ...executable(auditListOptions({ client: api, body: { limit: ACTIVITY_LIMIT } })),
    enabled: isInstanceAdmin,
    throwOnError: false,
  });

  if (!isInstanceAdmin) {
    return (
      <Card
        title="Project & MCP activity"
        description="Instance-wide audit summaries are restricted to instance administrators."
      >
        <p className="max-w-prose text-sm leading-relaxed text-muted-foreground">
          MCP tool invocations and Content MCP policy updates are recorded in the instance audit
          log. Ask an instance administrator to review recent agent activity.
        </p>
      </Card>
    );
  }

  const events = query.data?.result ?? [];
  const visible = filterMcpEvents(events, scope);

  return (
    <Card
      title="Project & MCP activity"
      description="Recent MCP agent calls and management decisions across this instance. Sensitive payloads and actor IDs stay redacted."
    >
      <div className="grid gap-4">
        <div className="flex flex-wrap items-center justify-between gap-2">
          <ChoiceGroup
            label="Activity filter"
            options={scopeOptions}
            value={scope}
            onChange={setScope}
          />

          <div className="flex items-center gap-2">
            <Button
              variant="secondary"
              size="sm"
              disabled={query.isFetching}
              onClick={() => {
                void query.refetch();
              }}
            >
              <RotateCw aria-hidden />
              Refresh
            </Button>
            <Link to="/activity" className="text-xs font-medium text-brand hover:underline">
              Full activity log
            </Link>
          </div>
        </div>

        {query.isPending ? (
          <SkeletonOutline
            label="Loading recent activity"
            className="grid gap-2"
            shapes={["h-8 w-full", "h-8 w-full", "h-8 w-3/4"]}
          />
        ) : query.isError ? (
          <p role="alert" className="text-sm text-destructive">
            Could not load recent activity. Try refreshing or open the full activity log.
          </p>
        ) : visible.length === 0 && scope === "mcp" && events.length > 0 ? (
          <EmptyState icon={ScrollText} title="No recent MCP activity in the latest page.">
            Switch to <strong>All recent</strong> or open the full activity log to inspect older
            events.
          </EmptyState>
        ) : (
          <Events events={visible} />
        )}
      </div>
    </Card>
  );
}
