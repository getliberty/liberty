import { useMatches, useParams, useRouteContext } from "@tanstack/react-router";
import { useMemo } from "react";
import type { SectionFilter } from "@/app/palette/entries";
import { canWrite, type ReadAccess, type ReadTarget, readAccess } from "@/features/me/access";
import type { CommandName } from "@/features/me/commands";
import { useCurrentStanding } from "@/features/me/queries";
import { useCachedNames } from "./cached";
import { sectionOf, type TenantSection } from "./sections";

/** `principal.me` as the shell reads it: a failure stays out of the page. */
export function useStanding() {
  const { api } = useRouteContext({ from: "__root__" });
  return useCurrentStanding(api);
}

/** No organization or project role grants instance-wide access. */
export function hasInstanceAccess(standing: Standing) {
  return !standing.isError && standing.data?.result.instanceAdmin === true;
}

/** Where the current route runs its reads: its project (and organization, once known). */
function useCurrentProject() {
  const { projectId } = useParams({ strict: false });
  const names = useCachedNames({ projectId });
  return { projectId, organization: names.project?.organizationId };
}

/** A section's access, or `pending` while `principal.me` has not answered. */
export type SectionAccess = ReadAccess | { kind: "pending" };

/**
 * The section the current route shows and what `principal.me` answers for its read, so a page
 * the server would not show can name the role that opens it. Reads only the cache and
 * `principal.me`, which the sidebar keeps loaded; `pending` until it answers.
 */
export function useSectionAccess(): { section?: TenantSection; access: SectionAccess } {
  const { orgId } = useParams({ strict: false });
  const { projectId, organization } = useCurrentProject();
  const standing = useStanding();
  const leaf = useMatches().at(-1)?.routeId;
  const section = leaf ? sectionOf(leaf) : undefined;
  const target: ReadTarget | undefined = projectId
    ? { project: projectId, organization }
    : orgId
      ? { organization: orgId }
      : undefined;
  if (!section || !target) return { section, access: { kind: "unknown" } };
  if (standing.isPending) return { section, access: { kind: "pending" } };
  return { section, access: readAccess(standing.data?.result, target, section.read) };
}

/** Whether a standing query allows a write command at `target`. */
function allowsWrite(
  standing: ReturnType<typeof useStanding>,
  target: ReadTarget,
  command: CommandName,
): boolean {
  return !standing.isError && canWrite(standing.data?.result, target, command);
}

/** Whether the current principal's standing allows a write command at `target`. */
export function useCanWrite(command: CommandName, target: ReadTarget): boolean {
  const standing = useStanding();
  return allowsWrite(standing, target, command);
}

/** Returns a predicate checking whether a write command is allowed on the current project. */
export function useProjectCanWrite(projectId: string) {
  const names = useCachedNames({ projectId });
  const standing = useStanding();
  const target: ReadTarget = { project: projectId, organization: names.project?.organizationId };
  return (command: CommandName) => allowsWrite(standing, target, command);
}

/** Returns a predicate checking whether a write command is allowed on an organization. */
export function useOrgCanWrite(organization: string) {
  const standing = useStanding();
  const target: ReadTarget = { organization };
  return (command: CommandName) => allowsWrite(standing, target, command);
}

type Standing = Pick<ReturnType<typeof useStanding>, "data" | "isError">;

/**
 * The command palette's sections: it offers no place the sidebar hides. `current` is the open
 * project and its organization, once known.
 */
export function sectionFilter(
  standing: Standing,
  current: { projectId?: string; organization?: string },
): SectionFilter {
  return (section, place) => {
    if (place.kind === "directory") return !section.instanceOnly || hasInstanceAccess(standing);
    const read = sectionOf(section.routeId)?.read;
    if (!read) return true;
    const target: ReadTarget =
      place.kind === "project"
        ? {
            project: place.projectId,
            organization: place.projectId === current.projectId ? current.organization : undefined,
          }
        : { organization: place.orgId };
    return readAccess(standing.data?.result, target, read).kind === "allowed";
  };
}

/** `sectionFilter` for the current route and standing. */
export function useSectionFilter(): SectionFilter {
  const { projectId, organization } = useCurrentProject();
  const { data, isError } = useStanding();
  return useMemo(
    () => sectionFilter({ data, isError }, { projectId, organization }),
    [data, isError, projectId, organization],
  );
}
