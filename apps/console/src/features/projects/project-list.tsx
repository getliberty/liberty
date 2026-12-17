import { Link } from "@tanstack/react-router";
import { ChevronRight, FolderClosed } from "lucide-react";
import type { ProjectSummary } from "@/generated/types.gen";
import { Ident } from "@/ui/ident";

export function ProjectList({ projects }: { projects: readonly ProjectSummary[] }) {
  return (
    <ul className="@container divide-y divide-border border-y border-border">
      {projects.map(({ id, displayName }) => {
        return (
          <li
            key={id}
            className="group relative grid grid-cols-[auto_minmax(0,1fr)_auto] items-center gap-x-3 py-3 pr-1 @sm:grid-cols-[auto_minmax(0,1fr)_auto_auto]"
          >
            <span className="row-span-2 grid size-8 place-items-center rounded-lg bg-brand-subtle text-brand @sm:row-span-1">
              <FolderClosed aria-hidden className="size-4" />
            </span>
            <Link
              to="/projects/$projectId"
              params={{ projectId: id }}
              className="text-sm font-medium wrap-anywhere transition-colors after:absolute after:inset-0 hover:text-brand"
            >
              {displayName || id}
            </Link>
            <Ident
              className="relative col-start-2 w-fit @sm:col-start-3"
              value={id}
              label="project id"
            />
            <ChevronRight
              aria-hidden
              className="pointer-events-none col-start-3 row-span-2 row-start-1 size-4 text-muted-foreground transition-transform group-hover:translate-x-0.5 @sm:col-start-4 @sm:row-span-1"
            />
          </li>
        );
      })}
    </ul>
  );
}
