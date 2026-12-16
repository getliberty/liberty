import type { ProjectSummary } from "@/generated/types.gen";

/** Projects under their organization, in the order the list answered them. */
export type OrganizationGroup = { organization: string; projects: ProjectSummary[] };

/**
 * Groups listed projects by organization. The current organization always gets a group, even
 * when none of its projects is listed, so its own sections stay reachable.
 */
export function groupProjects(listed: readonly ProjectSummary[], current?: string) {
  const groups = new Map<string, ProjectSummary[]>();
  for (const project of listed) {
    const group = groups.get(project.organizationId);
    if (group) group.push(project);
    else groups.set(project.organizationId, [project]);
  }
  if (current && !groups.has(current)) groups.set(current, []);
  return [...groups].map(
    ([organization, projects]): OrganizationGroup => ({ organization, projects }),
  );
}
