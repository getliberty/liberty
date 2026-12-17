import { ScrollText } from "lucide-react";
import type { AuditAuditSummary } from "@/generated/types.gen";
import { Badge, type BadgeTone } from "@/ui/badge";
import { EmptyState } from "@/ui/empty-state";
import { RelativeTime } from "@/ui/relative-time";
import { Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from "@/ui/table";

const actors = {
  user: "User",
  robot: "Robot",
  local_operator: "Local operator",
  system: "System",
} satisfies Record<AuditAuditSummary["actorKind"], string>;

const outcomes = {
  applied: "success",
  denied: "warning",
  failed: "destructive",
} satisfies Record<AuditAuditSummary["outcome"], BadgeTone>;

export function Events({ events }: { events: AuditAuditSummary[] }) {
  if (!events.length) {
    return (
      <EmptyState icon={ScrollText} title="No management activity recorded yet.">
        Changes made here, with the CLI or through MCP appear as they commit.
      </EmptyState>
    );
  }
  const now = Date.now();
  return (
    <Table aria-label="Management activity">
      <TableHeader>
        <TableHead>Command</TableHead>
        <TableHead>Actor</TableHead>
        <TableHead>Outcome</TableHead>
        <TableHead>When</TableHead>
      </TableHeader>
      <TableBody>
        {events.map(({ eventId, command, at, actorKind, frontEnd, outcome }) => (
          <TableRow key={eventId}>
            <TableCell>
              {command ? (
                <code className="ident font-medium">{command}</code>
              ) : (
                <span className="text-muted-foreground">Unknown or retired command</span>
              )}
            </TableCell>
            <TableCell className="whitespace-nowrap text-muted-foreground">
              {actors[actorKind]} · {frontEnd.toUpperCase()}
            </TableCell>
            <TableCell>
              <Badge tone={outcomes[outcome]}>{outcome}</Badge>
            </TableCell>
            <TableCell className="whitespace-nowrap text-muted-foreground">
              <RelativeTime at={at} now={now} />
            </TableCell>
          </TableRow>
        ))}
      </TableBody>
    </Table>
  );
}
