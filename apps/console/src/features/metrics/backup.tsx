import { Archive, TriangleAlert } from "lucide-react";
import type { InstanceBackupReport } from "@/generated/types.gen";
import { cn } from "@/ui/cn";
import { exactInstant } from "@/ui/dates";

const states = {
  completed: "Backup completed",
  failed: "Backup failed",
  running: "Backup started",
  unavailable: "Backup status unavailable",
} satisfies Record<InstanceBackupReport["state"], string>;

/** A job report says nothing about whether an operator tested a restore. */
export function BackupStatus({ report }: { report: InstanceBackupReport }) {
  const { state, startedAt, completedAt } = report;
  const attention = state === "failed" || state === "unavailable";
  const Icon = attention ? TriangleAlert : Archive;
  const when = completedAt ?? startedAt;
  return (
    <div className="flex flex-wrap items-center gap-x-3 gap-y-1 border-t border-border px-4 py-3 text-[0.8125rem]">
      <span
        className={cn("inline-flex items-center gap-2 font-medium", attention && "text-warning")}
      >
        <Icon className="size-4" aria-hidden />
        {states[state]}
      </span>
      {when && (
        <time className="text-muted-foreground" dateTime={when}>
          {exactInstant(when)}
        </time>
      )}
      {attention && (
        <span className="text-muted-foreground">
          {state === "failed"
            ? "Check the backup job log."
            : "Check the status file and its permissions."}
        </span>
      )}
    </div>
  );
}
