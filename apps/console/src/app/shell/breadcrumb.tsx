import { Link, useMatches, useParams } from "@tanstack/react-router";
import type { ReactNode } from "react";
import { useCachedNames } from "./cached";
import { directorySections, sectionOf } from "./sections";

type Crumb = { key: string; label: ReactNode; link?: ReactNode };

/** The steps from a directory to the current view, from the route and the cached names. */
function useCrumbs(): Crumb[] {
  const matches = useMatches();
  const { projectId, orgId } = useParams({ strict: false });
  const names = useCachedNames({ projectId, orgId });
  const leaf = matches.at(-1)?.routeId;
  const crumbs: Crumb[] = [];

  const parent = projectId ? "/projects" : orgId ? "/organizations" : undefined;
  const directory = directorySections.find((section) =>
    parent ? section.to === parent : section.routeId === leaf,
  );
  if (directory) {
    const link = <Link to={directory.to}>{directory.label}</Link>;
    crumbs.push({ key: "directory", label: directory.label, link });
  }
  if (projectId) {
    const params = { projectId };
    const label = names.projectName;
    crumbs.push({
      key: "project",
      label,
      link: (
        <Link to="/projects/$projectId" params={params}>
          {label}
        </Link>
      ),
    });
  }
  if (orgId) {
    const params = { orgId };
    const label = names.organizationName;
    crumbs.push({
      key: "org",
      label,
      link: (
        <Link to="/organizations/$orgId" params={params}>
          {label}
        </Link>
      ),
    });
  }
  const section = leaf && sectionOf(leaf);
  if (section) crumbs.push({ key: "section", label: section.label });
  return crumbs;
}

/** The trail from a directory to the current view; the last step is the page itself. */
export function Breadcrumb() {
  const crumbs = useCrumbs();
  return (
    <nav aria-label="Breadcrumb" className="min-w-0">
      <ol className="flex min-w-0 items-center gap-2 text-[0.8125rem] text-muted-foreground">
        {crumbs.map((crumb, index) => {
          const last = index === crumbs.length - 1;
          return (
            <li
              key={crumb.key}
              className={
                last
                  ? "flex min-w-0 items-center gap-2 font-medium text-foreground"
                  : "flex min-w-0 items-center gap-2 max-sm:hidden [&_a]:rounded-sm [&_a]:hover:text-foreground"
              }
              aria-current={last ? "page" : undefined}
            >
              {index > 0 && (
                <span
                  aria-hidden
                  className="h-3.5 w-px shrink-0 rotate-[18deg] bg-muted-foreground/35 max-sm:hidden"
                />
              )}
              <span className="truncate">{last || !crumb.link ? crumb.label : crumb.link}</span>
            </li>
          );
        })}
      </ol>
    </nav>
  );
}
